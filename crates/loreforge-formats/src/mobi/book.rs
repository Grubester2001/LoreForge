//! The structure of a MOBI file: a Palm database whose first record holds the MOBI header,
//! the EXTH metadata block and the full title.
//!
//! Layout of the database: a 78-byte header (name, dates, type and creator at offset 60, record
//! count at 76), then one 8-byte entry per record (its offset, then attributes), then the
//! records. Layout of record 0: the 16-byte Palm DOC header (compression, text length, record
//! count, record size, encryption), the MOBI header (`MOBI`, its length, type, code page, ...),
//! the EXTH block if flag 0x40 is set, and the title at the offset the MOBI header gives.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use super::text::Codec;
use crate::FormatError;

/// Size of the Palm database header.
const DATABASE_HEADER: usize = 78;
/// Where the MOBI header starts in record 0, after the Palm DOC header.
pub(crate) const MOBI_START: usize = 16;
/// Largest record 0 read; real ones are a few kilobytes plus 8 KiB of padding.
const MAX_RECORD0: u64 = 16 << 20;
/// EXTH flag in the MOBI header.
pub(crate) const HAS_EXTH: u32 = 0x40;
/// EXTH record holding the index of the KF8 header record in a joint MOBI/KF8 file.
const KF8_BOUNDARY: u32 = 121;

/// A MOBI header field: offsets in record 0, as Calibre reads them.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Field {
    /// Encryption type (u16), in the Palm DOC header.
    Encryption = 12,
    /// MOBI header length (u32), counted from the `MOBI` signature.
    HeaderLength = 20,
    /// Text encoding (u32).
    CodePage = 28,
    /// Offset of the full title in record 0 (u32).
    TitleOffset = 0x54,
    /// Length of the full title (u32).
    TitleLength = 0x58,
    /// Windows language id of the book (u32).
    Locale = 0x5c,
    /// Flags; 0x40 marks an EXTH block (u32).
    ExthFlags = 0x80,
}

/// A big-endian `u32` at `offset`, if `data` is long enough.
pub(crate) fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    // `try_into` turns the 4-byte slice into an array; it cannot fail here.
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

/// Write `value` big-endian at `offset`; `data` must be long enough.
pub(crate) fn write_u32(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

/// `data[start..end]` with Python's slicing rules: out-of-range bounds are clamped, and an end
/// before the start gives an empty slice.
fn clamped(data: &[u8], start: usize, end: usize) -> &[u8] {
    let start = start.min(data.len());
    &data[start..end.clamp(start, data.len())]
}

/// The Palm database of a MOBI file: its record offsets and record 0.
#[derive(Debug)]
pub(crate) struct Database {
    /// The open file.
    pub(crate) file: File,
    /// The database header and record list, as stored.
    pub(crate) header: Vec<u8>,
    /// The type and creator (`BOOKMOBI`, `TEXtREAd`).
    pub(crate) kind: [u8; 8],
    /// Each record's start offset.
    pub(crate) offsets: Vec<u32>,
    /// The file's length.
    pub(crate) length: u64,
}

impl Database {
    /// Open the MOBI file at `path` and read its record list.
    ///
    /// # Errors
    ///
    /// [`FormatError::Io`] if the file cannot be read, [`FormatError::Invalid`] if it is not a
    /// MOBI or Palm DOC book or its record list is damaged.
    pub(crate) fn open(path: &Path) -> Result<Self, FormatError> {
        let mut file = File::open(path)?;
        let length = file.metadata()?.len();
        let mut header = vec![0; DATABASE_HEADER];
        file.read_exact(&mut header)
            .map_err(|_| invalid("too short for a Palm database header"))?;
        let mut kind = [0; 8];
        kind.copy_from_slice(&header[60..68]);
        // Calibre compares the type and creator without regard to case.
        if !kind.eq_ignore_ascii_case(b"BOOKMOBI") && !kind.eq_ignore_ascii_case(b"TEXTREAD") {
            return Err(invalid("not a MOBI or PalmDOC book"));
        }
        let count = usize::from(u16::from_be_bytes([header[76], header[77]]));
        header.resize(DATABASE_HEADER + 8 * count, 0);
        file.read_exact(&mut header[DATABASE_HEADER..])
            .map_err(|_| invalid("record list cut short"))?;
        let offsets = record_offsets(&header, length)?;
        Ok(Self {
            file,
            header,
            kind,
            offsets,
            length,
        })
    }

    /// Whether the database is a MOBI book (`BOOKMOBI`), the only kind that can be changed.
    pub(crate) fn is_book(&self) -> bool {
        self.kind.eq_ignore_ascii_case(b"BOOKMOBI")
    }

    /// The byte range of record `index`.
    pub(crate) fn span(&self, index: usize) -> Option<(u64, u64)> {
        let start = u64::from(*self.offsets.get(index)?);
        let end = self
            .offsets
            .get(index + 1)
            .map_or(self.length, |&next| u64::from(next));
        Some((start, end))
    }

    /// The bytes of record `index`.
    ///
    /// # Errors
    ///
    /// [`FormatError::Invalid`] if there is no such record or it is implausibly large, and
    /// [`FormatError::Io`] if it cannot be read.
    pub(crate) fn record(&mut self, index: usize) -> Result<Vec<u8>, FormatError> {
        let (start, end) = self.span(index).ok_or_else(|| invalid("record missing"))?;
        if end - start > MAX_RECORD0 {
            return Err(invalid("header record too large"));
        }
        // The size was just checked to be at most 16 MiB, so it fits in `usize`.
        let mut data = vec![0; usize::try_from(end - start).unwrap_or(0)];
        self.file.seek(SeekFrom::Start(start))?;
        self.file.read_exact(&mut data)?;
        Ok(data)
    }
}

/// The record offsets in the record list of the database header `header` (78 bytes, then 8
/// bytes per record), checked to be in order, after the list and within a file of `length`
/// bytes.
///
/// # Errors
///
/// [`FormatError::Invalid`] if they are not.
fn record_offsets(header: &[u8], length: u64) -> Result<Vec<u32>, FormatError> {
    let offsets: Vec<u32> = header[DATABASE_HEADER.min(header.len())..]
        // Each 8-byte entry starts with the record's offset.
        .as_chunks::<8>()
        .0
        .iter()
        .map(|entry| u32::from_be_bytes([entry[0], entry[1], entry[2], entry[3]]))
        .collect();
    let ordered = offsets.windows(2).all(|pair| pair[0] <= pair[1]);
    let inside = offsets.last().is_none_or(|&last| u64::from(last) <= length);
    let after_list = offsets
        .first()
        .is_none_or(|&first| first as usize >= header.len());
    if !ordered || !inside || !after_list {
        return Err(invalid("record offsets out of order"));
    }
    Ok(offsets)
}

/// The records of the MOBI book (`BOOKMOBI`) whose bytes are `bytes`, each a slice of them.
///
/// # Errors
///
/// [`FormatError::Invalid`] if `bytes` are not a MOBI book or its record list is damaged.
pub(crate) fn records_of(bytes: &[u8]) -> Result<Vec<&[u8]>, FormatError> {
    let header = bytes
        .get(..DATABASE_HEADER)
        .ok_or_else(|| invalid("too short for a Palm database header"))?;
    if !header[60..68].eq_ignore_ascii_case(b"BOOKMOBI") {
        return Err(invalid("not a MOBI book"));
    }
    let count = usize::from(u16::from_be_bytes([header[76], header[77]]));
    let list = bytes
        .get(..DATABASE_HEADER + 8 * count)
        .ok_or_else(|| invalid("record list cut short"))?;
    let offsets = record_offsets(list, bytes.len() as u64)?;
    Ok(offsets
        .iter()
        .enumerate()
        .map(|(index, &start)| {
            let end = offsets
                .get(index + 1)
                .map_or(bytes.len(), |&next| next as usize);
            &bytes[start as usize..end]
        })
        .collect())
}

/// An EXTH record: its type and content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExthRecord<'data> {
    /// Record type, e.g. 100 for an author.
    pub(crate) kind: u32,
    /// Raw content.
    pub(crate) content: &'data [u8],
}

/// Record 0 of a MOBI book, as Calibre's `BookHeader` reads it.
#[derive(Debug)]
pub(crate) struct Header<'data> {
    /// The record's bytes.
    pub(crate) data: &'data [u8],
    /// The text encoding.
    pub(crate) codec: Codec,
    /// The MOBI header length; 0 when the record has no MOBI header.
    pub(crate) mobi_length: usize,
    /// The full title's bytes, or `None` where Calibre reports "Unknown".
    pub(crate) title: Option<&'data [u8]>,
    /// The locale field.
    pub(crate) locale: u32,
    /// The EXTH records, if the header has a valid EXTH block.
    pub(crate) exth: Option<Vec<ExthRecord<'data>>>,
}

impl<'data> Header<'data> {
    /// Parse record 0. A record of 16 bytes or fewer is an old Palm DOC book with no MOBI header.
    pub(crate) fn parse(data: &'data [u8]) -> Self {
        let field = |field: Field| read_u32(data, field as usize);
        if data.len() <= MOBI_START {
            return Self {
                data,
                codec: Codec::Windows1252,
                mobi_length: 0,
                title: None,
                locale: 0,
                exth: None,
            };
        }
        let mobi_length = field(Field::HeaderLength).map_or(0, |length| length as usize);
        let codec = Codec::from_code_page(field(Field::CodePage).unwrap_or(0));
        let title = match (field(Field::TitleOffset), field(Field::TitleLength)) {
            (Some(offset), Some(length)) => {
                let start = offset as usize;
                let end = start.saturating_add(length as usize);
                // As in Calibre, the title must end before the record does.
                (end < data.len()).then(|| &data[start..end])
            }
            _ => None,
        };
        let has_exth = field(Field::ExthFlags).is_some_and(|flags| flags & HAS_EXTH != 0);
        let exth = has_exth
            .then(|| parse_exth(data.get(MOBI_START.saturating_add(mobi_length)..)?))
            .flatten();
        Self {
            data,
            codec,
            mobi_length,
            title,
            locale: field(Field::Locale).unwrap_or(0),
            exth,
        }
    }

    /// The index of the KF8 header record in a joint MOBI/KF8 file.
    pub(crate) fn kf8_header(&self) -> Option<usize> {
        let record = self
            .exth
            .as_ref()?
            .iter()
            .find(|record| record.kind == KF8_BOUNDARY)?;
        let index = read_u32(record.content, 0)?;
        // 0xFFFFFFFF means "none".
        (index != u32::MAX).then_some(index as usize)
    }

    /// The encryption type: 0 for none, 1 or 2 for DRM.
    pub(crate) fn encryption(&self) -> u16 {
        self.data
            .get(Field::Encryption as usize..Field::Encryption as usize + 2)
            .map_or(0, |bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
    }
}

/// The records of the EXTH block at the start of `data`, or `None` where Calibre rejects the
/// block (it is cut short).
fn parse_exth(data: &[u8]) -> Option<Vec<ExthRecord<'_>>> {
    let count = read_u32(data, 8)?;
    let mut records = Vec::with_capacity(count.min(1024) as usize);
    let mut position: usize = 12;
    for _ in 0..count {
        let kind = read_u32(data, position)?;
        let size = read_u32(data, position + 4)? as usize;
        let content = clamped(data, position + 8, position.saturating_add(size));
        records.push(ExthRecord { kind, content });
        position = position.saturating_add(size);
    }
    Some(records)
}

/// An invalid-file error for MOBI.
pub(crate) fn invalid(reason: &'static str) -> FormatError {
    FormatError::Invalid {
        format: "MOBI",
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_clamp_like_python() {
        let data = b"abcdef";
        assert_eq!(clamped(data, 2, 4), b"cd");
        assert_eq!(clamped(data, 4, 2), b"");
        assert_eq!(clamped(data, 4, 99), b"ef");
        assert_eq!(clamped(data, 99, 100), b"");
    }

    #[test]
    fn exth_blocks_cut_short_are_rejected() {
        let mut block = b"EXTH\0\0\0\x18\0\0\0\x02".to_vec();
        block.extend_from_slice(b"\0\0\0\x64\0\0\0\x0bAnn");
        assert_eq!(parse_exth(&block), None);
        block.extend_from_slice(b"\0\0\0\x65\0\0\0\x09X");
        let records = parse_exth(&block).expect("complete block");
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].content, b"Ann");
    }
}
