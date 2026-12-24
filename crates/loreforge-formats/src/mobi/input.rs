//! Reading a MOBI book into a [`Publication`] for conversion: the KF8 part of an AZW3 or joint
//! MOBI/KF8 file (see [`super::kf8`]), else the older MOBI 6 text (see [`super::mobi6`]), with
//! the pieces both share: the pictures and fonts among the resource records, the cover, the
//! table of contents index, and changes to a text made in one pass.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use flate2::read::ZlibDecoder;
use regex::bytes::Regex;

use super::book::{Header, read_u32, records_of};
use super::index::{Entry, Index};
use super::{kf8, mobi6};
use crate::convert::{Publication, Resource, SpineItem, TocLink};
use crate::cover::ImageFormat;
use crate::{FormatError, ReadContext};

/// Where record 0 holds the number of the first resource (picture or font) record.
pub(super) const FIRST_RESOURCE: usize = 0x6C;
/// The EXTH record holding the cover's position among the resource records.
const EXTH_COVER_OFFSET: u32 = 201;
/// The EXTH record holding where the book came from; Calibre writes `calibre:<uuid>`.
const EXTH_SOURCE: u32 = 112;
/// How many leading bytes of an obfuscated font are combined (by exclusive or) with its key.
const FONT_OBFUSCATED_BYTES: usize = 1040;
/// The most zlib can expand data: about 1032 bytes out for every byte in.
const ZLIB_MAX_RATIO: usize = 1032;
/// The version a KF8 header gives.
const KF8_VERSION: u32 = 8;
/// Where a header record holds its MOBI version.
const VERSION: usize = 36;

/// An `id` attribute.
static ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\sid\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("valid regular expression")
});

/// The pictures and fonts of a book, by their number among the resource records (counted from
/// 1, as `kindle:embed` links and `recindex` attributes count), each with its offset among them.
pub(super) type Resources = BTreeMap<usize, (Resource, usize)>;

/// Read the MOBI, AZW or AZW3 book at `path` into a [`Publication`].
///
/// A file with a KF8 part (AZW3, or a joint MOBI/KF8 file) is read from it, as Calibre reads
/// it; an older MOBI book is read from its MOBI 6 text, split into pages at its page breaks.
///
/// # Errors
///
/// [`FormatError::Io`] if the file cannot be read, [`FormatError::Invalid`] if it is not a MOBI
/// book or its structure is damaged, [`FormatError::Encrypted`] for a book with DRM and
/// [`FormatError::Unsupported`] for text compressed in a way MOBI books do not use.
///
/// # Examples
///
/// ```no_run
/// use loreforge_formats::epub::write_publication;
/// use loreforge_formats::mobi::read_publication;
///
/// let book = read_publication("Dune.azw3".as_ref())?;
/// write_publication(&book, "Dune.epub".as_ref())?;
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_publication(path: &Path) -> Result<Publication, FormatError> {
    read_publication_from(&std::fs::read(path)?, &ReadContext::now())
}

/// Read the MOBI book whose bytes are `bytes` into a [`Publication`], reading dates with
/// `context`.
///
/// # Errors
///
/// As [`read_publication`].
pub fn read_publication_from(
    bytes: &[u8],
    context: &ReadContext,
) -> Result<Publication, FormatError> {
    let records = records_of(bytes)?;
    let header = Header::parse(records.first().copied().unwrap_or_default());
    if header.encryption() != 0 {
        return Err(FormatError::Encrypted {
            reason: "the book is protected by DRM",
        });
    }
    match header.kf8_header() {
        Some(base) => kf8::read(&records, &header, base, context),
        None if read_u32(header.data, VERSION) == Some(KF8_VERSION) => {
            kf8::read(&records, &header, 0, context)
        }
        None => mobi6::read(&records, &header, context),
    }
}

/// The pictures and fonts among `records` from the first resource record, `first`, to `end`.
pub(super) fn resources(records: &[&[u8]], first: usize, end: usize) -> Resources {
    let mut resources = BTreeMap::new();
    for (offset, record) in records
        .get(first..end)
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        let number = offset + 1;
        let found = if record.starts_with(b"FONT") {
            font(record).map(|data| {
                let (extension, media_type) = if data.starts_with(b"OTTO") {
                    ("otf", "font/otf")
                } else {
                    ("ttf", "font/ttf")
                };
                (
                    data,
                    format!("fonts/font{number:04}.{extension}"),
                    media_type,
                )
            })
        } else {
            ImageFormat::sniff(record)
                .and_then(image_kind)
                .map(|(extension, media_type)| {
                    (
                        record.to_vec(),
                        format!("images/image{number:04}.{extension}"),
                        media_type,
                    )
                })
        };
        if let Some((data, path, media_type)) = found {
            let resource = Resource {
                path,
                media_type: media_type.to_owned(),
                data,
            };
            resources.insert(number, (resource, offset));
        }
    }
    resources
}

/// The file extension and media type of a picture in `format`, for the formats books use.
fn image_kind(format: ImageFormat) -> Option<(&'static str, &'static str)> {
    match format {
        ImageFormat::Jpeg => Some(("jpg", "image/jpeg")),
        ImageFormat::Png => Some(("png", "image/png")),
        ImageFormat::Gif => Some(("gif", "image/gif")),
        ImageFormat::Bmp => Some(("bmp", "image/bmp")),
        ImageFormat::Webp => Some(("webp", "image/webp")),
        _ => None,
    }
}

/// The font a `FONT` record holds: after its 24-byte header (`FONT`, the font's size, flags,
/// where the data starts, the key's length and where the key is), with the obfuscation undone
/// (flag 2) and then decompressed with zlib (flag 1). `None` if the record is damaged.
fn font(record: &[u8]) -> Option<Vec<u8>> {
    let size = read_u32(record, 4)? as usize;
    let flags = read_u32(record, 8)?;
    let data_start = read_u32(record, 12)? as usize;
    let key_length = read_u32(record, 16)? as usize;
    let key_start = read_u32(record, 20)? as usize;
    let mut data = record.get(data_start..)?.to_vec();
    if flags & 2 != 0 {
        let key = record.get(key_start..key_start + key_length)?;
        if !key.is_empty() {
            for (byte, key_byte) in data
                .iter_mut()
                .take(FONT_OBFUSCATED_BYTES)
                .zip(key.iter().cycle())
            {
                *byte ^= key_byte;
            }
        }
    }
    if flags & 1 != 0 {
        // The header's size is only trusted as far as zlib could expand the data, and the
        // output stops there too: `take` caps how much the decoder may produce.
        let mut font = Vec::with_capacity(size.min(data.len().saturating_mul(ZLIB_MAX_RATIO)));
        ZlibDecoder::new(data.as_slice())
            .take(size as u64)
            .read_to_end(&mut font)
            .ok()?;
        data = font;
    }
    Some(data)
}

/// The cover's path: the picture the EXTH cover offset names.
pub(super) fn cover(header: &Header<'_>, resources: &Resources) -> Option<String> {
    let offset = header
        .exth
        .as_ref()?
        .iter()
        .filter(|record| record.kind == EXTH_COVER_OFFSET)
        .filter_map(|record| read_u32(record.content, 0))
        .rfind(|&offset| offset != u32::MAX)? as usize;
    resources
        .values()
        .find(|(resource, at)| *at == offset && resource.media_type.starts_with("image/"))
        .map(|(resource, _)| resource.path.clone())
}

/// The book's UUID, from the `calibre:<uuid>` source Calibre writes.
pub(super) fn calibre_uuid(header: &Header<'_>) -> Option<String> {
    header
        .exth
        .as_ref()?
        .iter()
        .filter(|record| record.kind == EXTH_SOURCE)
        .find_map(|record| {
            let source = std::str::from_utf8(record.content).ok()?;
            source
                .strip_prefix("calibre:")
                .map(|uuid| uuid.trim().to_owned())
        })
}

/// The spine of a book whose documents (in reading order) are among `resources`.
pub(super) fn spine_of(resources: &[Resource]) -> Vec<SpineItem> {
    resources
        .iter()
        .filter(|resource| resource.is_document())
        .map(|document| SpineItem {
            path: document.path.clone(),
            linear: true,
        })
        .collect()
}

/// The path of page `number`.
pub(super) fn page_path(number: usize) -> String {
    format!("text/part{number:04}.xhtml")
}

/// One change to a text: the bytes from the first offset to the second replaced by the third.
pub(super) type Edit = (usize, usize, Vec<u8>);

/// `text` with `edits` made, in one pass. An insertion (an empty range) goes before a change
/// starting at the same place; changes never overlap in a well-formed book, and in a damaged
/// one the first wins.
pub(super) fn apply_edits(text: &[u8], mut edits: Vec<Edit>) -> Vec<u8> {
    edits.sort_unstable_by_key(|&(start, end, _)| (start, end));
    let added: usize = edits.iter().map(|(_, _, with)| with.len()).sum();
    let mut out = Vec::with_capacity(text.len() + added);
    let mut copied = 0;
    for (start, end, with) in edits {
        if start < copied {
            continue;
        }
        out.extend_from_slice(&text[copied..start]);
        out.extend_from_slice(&with);
        copied = end;
    }
    out.extend_from_slice(&text[copied..]);
    out
}

/// Add to `edits` the ids `ids` (by offset into `text`): an attribute after the element's name
/// where an element with a plain name (not a closing tag, nor `mbp:` markup) starts at the
/// offset, else an empty `<a>` element there.
pub(super) fn id_edits(text: &[u8], ids: &BTreeMap<usize, String>, edits: &mut Vec<Edit>) {
    edits.extend(ids.iter().map(|(&at, id)| {
        let at = at.min(text.len());
        let name_end = text
            .get(at + 1..)
            .filter(|_| text[at] == b'<')
            .and_then(|after| {
                let length = after
                    .iter()
                    .position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'>' | b'/'))
                    .unwrap_or(after.len());
                let name = &after[..length];
                let plain = name.first().is_some_and(u8::is_ascii_alphabetic)
                    && name.iter().all(u8::is_ascii_alphanumeric);
                plain.then_some(at + 1 + length)
            });
        match name_end {
            Some(name_end) => (name_end, name_end, format!(" id=\"{id}\"").into_bytes()),
            None => (at, at, format!("<a id=\"{id}\"></a>").into_bytes()),
        }
    }));
}

/// Where the element at or around `offset` in `text` starts: `offset` itself if it starts an
/// element there or lies in text, else the start of the tag `offset` falls inside.
pub(super) fn element_start(text: &[u8], offset: usize) -> usize {
    let offset = offset.min(text.len());
    let before = &text[..offset];
    let opened = before.iter().rposition(|&byte| byte == b'<');
    let closed = before.iter().rposition(|&byte| byte == b'>');
    match (opened, closed) {
        // Inside a tag that is not a closing tag: its start.
        (Some(open), closed)
            if closed.is_none_or(|close| close < open) && text.get(open + 1) != Some(&b'/') =>
        {
            open
        }
        _ => offset,
    }
}

/// The `id` of the element starting at `at` in `text`, if it has one.
pub(super) fn existing_id(text: &[u8], at: usize) -> Option<String> {
    if text.get(at) != Some(&b'<') {
        return None;
    }
    let end = text[at..].iter().position(|&byte| byte == b'>')? + at;
    let captures = ID.captures(&text[at..end])?;
    let id = captures.get(1).or_else(|| captures.get(2))?;
    Some(String::from_utf8_lossy(id.as_bytes()).into_owned())
}

/// The table of contents in the index `index`: each entry's title (a `CNCX` string, tag 3) and
/// the page and id `place` finds for it, in the order of the tree its parent tags (21) describe.
pub(super) fn toc_links(
    index: &Index,
    mut place: impl FnMut(&Entry) -> Option<(usize, String)>,
) -> Vec<TocLink> {
    let mut children: BTreeMap<Option<u32>, Vec<usize>> = BTreeMap::new();
    for (number, entry) in index.entries.iter().enumerate() {
        children.entry(entry.value(21)).or_default().push(number);
    }
    let mut links = Vec::with_capacity(index.entries.len());
    // Depth first from the entries without a parent, each entry's children in index order.
    let mut pending: Vec<(usize, usize)> = children.get(&None).map_or_else(Vec::new, |roots| {
        roots.iter().rev().map(|&root| (root, 0)).collect()
    });
    while let Some((number, depth)) = pending.pop() {
        let Some(entry) = index.entries.get(number) else {
            continue;
        };
        let title = entry
            .value(3)
            .and_then(|address| index.strings.get(&address));
        if let Some(title) = title
            && let Some((page, id)) = place(entry)
        {
            links.push(TocLink {
                title: collapsed(title),
                depth,
                path: page_path(page),
                fragment: Some(id),
            });
        }
        let own = u32::try_from(number).ok();
        if let Some(kids) = children.get(&own) {
            pending.extend(kids.iter().rev().map(|&kid| (kid, depth + 1)));
        }
    }
    links
}

/// `text` with its runs of white space made single spaces, and trimmed.
pub(super) fn collapsed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Resources by their number, from their paths, for tests.
#[cfg(test)]
pub(super) fn pictures(paths: &[&str]) -> Resources {
    paths
        .iter()
        .enumerate()
        .map(|(offset, path)| {
            let resource = Resource {
                path: (*path).to_owned(),
                media_type: crate::convert::guess_media_type(path).to_owned(),
                data: Vec::new(),
            };
            (offset + 1, (resource, offset))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_inside_tags_move_to_the_tag_start() {
        let text = b"<p class=\"x\">Hello <b>world</b></p>";
        assert_eq!(element_start(text, 0), 0);
        assert_eq!(element_start(text, 5), 0);
        assert_eq!(element_start(text, 15), 15);
        // Inside a closing tag: the place itself.
        assert_eq!(element_start(text, 29), 29);
    }

    #[test]
    fn ids_become_attributes_of_plain_elements_else_anchors() {
        let text = b"<p>A</p><mbp:pagebreak/>B";
        let ids = BTreeMap::from([
            (0, "one".to_owned()),
            (4, "two".to_owned()),
            (8, "three".to_owned()),
            (24, "four".to_owned()),
        ]);
        let mut edits = Vec::new();

        id_edits(text, &ids, &mut edits);

        assert_eq!(
            String::from_utf8_lossy(&apply_edits(text, edits)),
            concat!(
                r#"<p id="one">A<a id="two"></a></p><a id="three"></a><mbp:pagebreak/>"#,
                r#"<a id="four"></a>B"#
            )
        );
    }

    #[test]
    fn edits_apply_in_order_and_the_first_of_overlapping_ones_wins() {
        let edits = vec![
            (4, 6, b"X".to_vec()),
            (0, 0, b"<".to_vec()),
            (5, 7, b"Y".to_vec()),
            (0, 1, b"a".to_vec()),
        ];

        assert_eq!(apply_edits(b"abcdefgh", edits), b"<abcdXgh");
    }

    #[test]
    fn obfuscated_and_compressed_fonts_are_restored() {
        let font_data = b"OTTO a font with enough bytes to compress well well well well".to_vec();
        let mut compressed = Vec::new();
        {
            use std::io::Write as _;
            let mut encoder =
                flate2::write::ZlibEncoder::new(&mut compressed, flate2::Compression::default());
            encoder.write_all(&font_data).expect("compress");
            encoder.finish().expect("finish");
        }
        let key = [0x5A_u8, 0xA5];
        for (byte, key_byte) in compressed.iter_mut().zip(key.iter().cycle()) {
            *byte ^= key_byte;
        }
        let mut record = b"FONT".to_vec();
        let size = u32::try_from(font_data.len()).expect("small");
        for value in [size, 3, 26, 2, 24] {
            record.extend_from_slice(&value.to_be_bytes());
        }
        record.extend_from_slice(&key);
        record.extend_from_slice(&compressed);

        assert_eq!(font(&record), Some(font_data));
    }
}
