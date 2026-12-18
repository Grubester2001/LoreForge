//! Writing MOBI metadata: record 0, and the KF8 header record of a joint MOBI/KF8 file, rebuilt
//! with a new EXTH block and title; every other record is copied unchanged.

use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::book::{
    Database, ExthRecord, Field, HAS_EXTH, Header, MOBI_START, invalid, read_u32, write_u32,
};
use super::text::locale_for;
use crate::replace::replace_file;
use crate::{BookMetadata, FormatError};

/// EXTH records LoreForge writes, replacing any the file has: author, publisher, description,
/// ISBN, subjects, publication date, ASIN, title and language.
const MANAGED: [u32; 9] = [100, 101, 103, 104, 105, 106, 113, 503, 524];
/// EXTH record whose `urn:isbn:` form Calibre also reads as the ISBN.
const SOURCE: u32 = 112;
/// Zero bytes after the title, as Calibre and Kindle's own tools leave for Kindle devices.
const TRAILING_PADDING: usize = 8192;

/// Write `metadata` into the MOBI book at `path`.
pub(crate) fn write(path: &Path, metadata: &BookMetadata) -> Result<(), FormatError> {
    let mut database = Database::open(path)?;
    if !database.is_book() {
        return Err(invalid(
            "only MOBI books can be changed, not PalmDOC text files",
        ));
    }
    let record0 = database.record(0)?;
    let header = Header::parse(&record0);
    if header.encryption() != 0 {
        return Err(FormatError::Encrypted {
            reason: "MOBI books with DRM cannot be changed",
        });
    }
    let mut replacements = vec![(0, rebuild(&header, metadata)?)];
    // A joint file also carries a KF8 header, which KF8 readers show; Calibre leaves it alone.
    if let Some(index) = header.kf8_header().filter(|&index| index > 0) {
        let kf8 = database.record(index)?;
        replacements.push((index, rebuild(&Header::parse(&kf8), metadata)?));
    }
    // `move` hands the database to the closure, which closes it before the file is replaced.
    replace_file(path, move |target| {
        copy_with_records(&mut database, &replacements, target)
    })
}

/// A header record with a new EXTH block and title.
fn rebuild(header: &Header<'_>, metadata: &BookMetadata) -> Result<Vec<u8>, FormatError> {
    let data = header.data;
    if header.mobi_length == 0 || data.len() < Field::ExthFlags as usize + 4 {
        return Err(invalid("header record has no MOBI header"));
    }
    let mut header_length = header.mobi_length;
    // A 0xE4-byte header is widened to 0xE8, its last field marked unused, as Calibre does.
    let widened = header_length == 0xe4;
    if widened {
        header_length = 0xe8;
    }
    let mut out = data[..data.len().min(MOBI_START + header_length)].to_vec();
    out.resize(MOBI_START + header_length, 0);
    if widened {
        write_u32(&mut out, Field::HeaderLength as usize, 0xe8);
        write_u32(&mut out, 0xf4, u32::MAX);
    }
    let flags = read_u32(&out, Field::ExthFlags as usize).unwrap_or(0);
    write_u32(&mut out, Field::ExthFlags as usize, flags | HAS_EXTH);

    let codec = header.codec;
    let new_records = new_records(metadata, |text| codec.encode(text));
    let kept = header
        .exth
        .iter()
        .flatten()
        .filter(|record| !MANAGED.contains(&record.kind) && !is_isbn_source(record))
        .map(|record| (record.kind, record.content.to_vec()));
    let mut records: Vec<(u32, Vec<u8>)> = kept.chain(new_records).collect();
    // A stable sort, so several authors stay in order.
    records.sort_by_key(|&(kind, _)| kind);
    let exth = exth_block(&records)?;
    let title = metadata
        .title
        .as_deref()
        .map_or_else(Vec::new, |title| codec.encode(title));

    let title_offset = to_u32(out.len() + exth.len())?;
    write_u32(&mut out, Field::TitleOffset as usize, title_offset);
    write_u32(&mut out, Field::TitleLength as usize, to_u32(title.len())?);
    write_u32(&mut out, Field::Locale as usize, locale(metadata));
    out.extend_from_slice(&exth);
    out.extend_from_slice(&title);
    // Pad to a multiple of four with at least one zero, then add the trailing padding.
    let padding = 4 - out.len() % 4 + TRAILING_PADDING;
    out.resize(out.len() + padding, 0);
    Ok(out)
}

/// Whether `record` is a source record giving an ISBN, which would bring back a removed ISBN.
fn is_isbn_source(record: &ExthRecord<'_>) -> bool {
    record.kind == SOURCE
        && record
            .content
            .trim_ascii_start()
            .get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"urn:isbn:"))
}

/// The EXTH records for `metadata`, with text encoded by `encode`.
fn new_records(metadata: &BookMetadata, encode: impl Fn(&str) -> Vec<u8>) -> Vec<(u32, Vec<u8>)> {
    let mut records = Vec::with_capacity(metadata.authors.len() + 8);
    let mut push = |kind: u32, text: &str| {
        if !text.is_empty() {
            records.push((kind, encode(text)));
        }
    };
    for author in &metadata.authors {
        push(100, author);
    }
    push(101, metadata.publisher.as_deref().unwrap_or_default());
    push(103, metadata.comments.as_deref().unwrap_or_default());
    push(104, identifier(metadata, "isbn"));
    push(105, &metadata.tags.join("; "));
    if let Some(published) = metadata.published {
        push(
            106,
            &published.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string(),
        );
    }
    push(113, identifier(metadata, "mobi-asin"));
    push(503, metadata.title.as_deref().unwrap_or_default());
    if let Some(code) = metadata.languages.first() {
        // Calibre writes the two-letter code where there is one.
        push(524, iso_639_1(code).unwrap_or(code));
    }
    records
}

/// The identifier `scheme` of `metadata`, or "".
fn identifier<'metadata>(metadata: &'metadata BookMetadata, scheme: &str) -> &'metadata str {
    metadata.identifiers.get(scheme).map_or("", String::as_str)
}

/// The ISO 639-1 code for an ISO 639-3 code, if it has one.
fn iso_639_1(code: &str) -> Option<&'static str> {
    isolang::Language::from_639_3(code)?.to_639_1()
}

/// The MOBI header locale for the primary language; 0 (unknown) without one.
fn locale(metadata: &BookMetadata) -> u32 {
    metadata
        .languages
        .first()
        .and_then(|code| iso_639_1(code))
        .map_or(0, locale_for)
}

/// An EXTH block holding `records`, padded with one to four zero bytes as Calibre pads it.
fn exth_block(records: &[(u32, Vec<u8>)]) -> Result<Vec<u8>, FormatError> {
    let body_length: usize = records.iter().map(|(_, content)| content.len() + 8).sum();
    let padding = 4 - body_length % 4;
    let mut block = Vec::with_capacity(12 + body_length + padding);
    block.extend_from_slice(b"EXTH");
    block.extend_from_slice(&to_u32(body_length + 12)?.to_be_bytes());
    block.extend_from_slice(&to_u32(records.len())?.to_be_bytes());
    for (kind, content) in records {
        block.extend_from_slice(&kind.to_be_bytes());
        block.extend_from_slice(&to_u32(content.len() + 8)?.to_be_bytes());
        block.extend_from_slice(content);
    }
    block.resize(block.len() + padding, 0);
    Ok(block)
}

/// `value` as a `u32` field, or an error if it does not fit.
fn to_u32(value: usize) -> Result<u32, FormatError> {
    u32::try_from(value).map_err(|_| invalid("too large for a MOBI file"))
}

/// Copy the database to `target` with the records in `replacements` (by index, ascending)
/// replaced and every record offset after them moved to match.
fn copy_with_records(
    database: &mut Database,
    replacements: &[(usize, Vec<u8>)],
    target: &mut impl Write,
) -> Result<(), FormatError> {
    // Each replaced record's byte range in the original file.
    let spans = replacements
        .iter()
        .map(|(index, _)| database.span(*index))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| invalid("record missing"))?;
    let mut header = database.header.clone();
    let mut shift: i64 = 0;
    for (index, &offset) in database.offsets.iter().enumerate() {
        let moved = u32::try_from(i64::from(offset) + shift)
            .map_err(|_| invalid("too large for a MOBI file"))?;
        let entry = 78 + 8 * index;
        header[entry..entry + 4].copy_from_slice(&moved.to_be_bytes());
        let replaced = replacements
            .iter()
            .zip(&spans)
            .find(|((at, _), _)| *at == index);
        if let Some(((_, content), (start, end))) = replaced {
            // Lengths are far below `i64::MAX`; the conversions cannot fail.
            shift +=
                i64::try_from(content.len()).unwrap_or(0) - i64::try_from(end - start).unwrap_or(0);
        }
    }
    target.write_all(&header)?;

    let file = &mut database.file;
    let mut position = header.len() as u64;
    file.seek(SeekFrom::Start(position))?;
    for ((_, content), &(start, end)) in replacements.iter().zip(&spans) {
        // `by_ref` (from `Read`, as `Write` has one too) lets `take` borrow the file.
        io::copy(&mut Read::by_ref(file).take(start - position), target)?;
        target.write_all(content)?;
        file.seek(SeekFrom::Start(end))?;
        position = end;
    }
    io::copy(file, target)?;
    Ok(())
}
