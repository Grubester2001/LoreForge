//! MOBI indexes (`INDX` records): the tables KF8 books keep their skeletons, fragments, table of
//! contents and guide in.
//!
//! An index starts with a header record whose `TAGX` section says which tags its entries may
//! have, how many values each tag holds and which bits of an entry's control bytes say how many
//! it has. Then come its data records, each listing entries through an `IDXT` table of offsets;
//! an entry is a length-prefixed name, the control bytes, and the tag values as forward
//! variable-width integers. Strings the entries point at live in the `CNCX` records after the
//! data records, each a variable-width length and UTF-8 text, addressed as record number
//! times 0x10000 plus offset.

use std::collections::HashMap;

use crate::FormatError;

/// An index entry: its name and its tags' values.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Entry {
    /// The entry's name (a number written out in decimal or base 32, or a word).
    pub(super) name: Vec<u8>,
    /// Each tag present, with its values.
    pub(super) tags: Vec<(u8, Vec<u32>)>,
}

impl Entry {
    /// The values of `tag`; empty if the entry lacks it.
    pub(super) fn values(&self, tag: u8) -> &[u32] {
        self.tags
            .iter()
            .find(|(found, _)| *found == tag)
            .map_or(&[], |(_, values)| values.as_slice())
    }

    /// The first value of `tag`, if the entry has it.
    pub(super) fn value(&self, tag: u8) -> Option<u32> {
        self.values(tag).first().copied()
    }
}

/// An index read in full: its entries in order and its strings.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Index {
    /// The entries of every data record, in order.
    pub(super) entries: Vec<Entry>,
    /// The `CNCX` strings, by address.
    pub(super) strings: HashMap<u32, String>,
}

/// A tag definition from the `TAGX` section.
#[derive(Debug, Clone, Copy)]
struct TagDefinition {
    tag: u8,
    values_per_entry: u8,
    mask: u8,
    end_of_control_byte: bool,
}

/// The error for a damaged index.
fn damaged() -> FormatError {
    FormatError::Invalid {
        format: "MOBI",
        reason: "an index is damaged",
    }
}

/// The big-endian `u32` at `offset` in `data`.
fn u32_at(data: &[u8], offset: usize) -> Result<u32, FormatError> {
    data.get(offset..offset + 4)
        .map(|bytes| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        .ok_or_else(damaged)
}

/// The forward variable-width integer at `*at` in `data` (7 bits a byte, the last byte marked
/// by its high bit), moving `*at` past it.
fn forward_integer(data: &[u8], at: &mut usize) -> Result<u32, FormatError> {
    let mut value: u32 = 0;
    for _ in 0..5 {
        let byte = *data.get(*at).ok_or_else(damaged)?;
        *at += 1;
        value = (value << 7) | u32::from(byte & 0x7F);
        if byte & 0x80 != 0 {
            return Ok(value);
        }
    }
    Err(damaged())
}

/// The index whose header is record `start` of `records`.
///
/// # Errors
///
/// [`FormatError::Invalid`] if a record is missing or damaged.
pub(super) fn read_index(records: &[&[u8]], start: usize) -> Result<Index, FormatError> {
    let header = *records.get(start).ok_or_else(damaged)?;
    if !header.starts_with(b"INDX") {
        return Err(damaged());
    }
    let header_length = u32_at(header, 4)? as usize;
    let data_records = u32_at(header, 24)? as usize;
    let string_records = u32_at(header, 52)? as usize;
    let tagx = header.get(header_length..).ok_or_else(damaged)?;
    if !tagx.starts_with(b"TAGX") {
        return Err(damaged());
    }
    let tagx_length = u32_at(tagx, 4)? as usize;
    let control_bytes = u32_at(tagx, 8)? as usize;
    let definitions: Vec<TagDefinition> = tagx
        .get(12..tagx_length)
        .ok_or_else(damaged)?
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[tag, values_per_entry, mask, end]| TagDefinition {
            tag,
            values_per_entry,
            mask,
            end_of_control_byte: end & 1 != 0,
        })
        .collect();

    let mut index = Index::default();
    for number in 1..=data_records {
        let record = *records.get(start + number).ok_or_else(damaged)?;
        read_entries(record, &definitions, control_bytes, &mut index.entries)?;
    }
    for number in 0..string_records {
        let record = *records
            .get(start + data_records + 1 + number)
            .ok_or_else(damaged)?;
        read_strings(record, number, &mut index.strings);
    }
    Ok(index)
}

/// Add the entries of the index data record `record` to `entries`.
fn read_entries(
    record: &[u8],
    definitions: &[TagDefinition],
    control_bytes: usize,
    entries: &mut Vec<Entry>,
) -> Result<(), FormatError> {
    let table = u32_at(record, 20)? as usize;
    let count = u32_at(record, 24)? as usize;
    if record.get(table..table + 4) != Some(b"IDXT") {
        return Err(damaged());
    }
    for number in 0..count {
        let at = table + 4 + 2 * number;
        let offset = record
            .get(at..at + 2)
            .map(|bytes| usize::from(u16::from_be_bytes([bytes[0], bytes[1]])))
            .ok_or_else(damaged)?;
        entries.push(read_entry(record, offset, definitions, control_bytes)?);
    }
    Ok(())
}

/// The entry at `offset` in `record`.
fn read_entry(
    record: &[u8],
    offset: usize,
    definitions: &[TagDefinition],
    control_bytes: usize,
) -> Result<Entry, FormatError> {
    let name_length = usize::from(*record.get(offset).ok_or_else(damaged)?);
    let name = record
        .get(offset + 1..offset + 1 + name_length)
        .ok_or_else(damaged)?
        .to_vec();
    let mut at = offset + 1 + name_length;
    let controls = record.get(at..at + control_bytes).ok_or_else(damaged)?;
    at += control_bytes;

    // First the control bytes say, per tag, how many values (or bytes of values) it has.
    let mut counts: Vec<(TagDefinition, Count)> = Vec::new();
    let mut control = 0;
    for definition in definitions {
        if definition.end_of_control_byte {
            control += 1;
            continue;
        }
        let byte = *controls.get(control).ok_or_else(damaged)?;
        let value = byte & definition.mask;
        if value == 0 {
            continue;
        }
        let count = if value == definition.mask && definition.mask.count_ones() > 1 {
            Count::Bytes(forward_integer(record, &mut at)? as usize)
        } else {
            // The count sits in the mask's bits: shift them down to the lowest bit.
            Count::Entries(usize::from(value >> definition.mask.trailing_zeros()))
        };
        counts.push((*definition, count));
    }
    // Then the values follow, tag by tag.
    let mut tags = Vec::with_capacity(counts.len());
    for (definition, count) in counts {
        let mut values = Vec::new();
        match count {
            Count::Entries(entries) => {
                for _ in 0..entries * usize::from(definition.values_per_entry) {
                    values.push(forward_integer(record, &mut at)?);
                }
            }
            Count::Bytes(bytes) => {
                let end = at + bytes;
                while at < end {
                    values.push(forward_integer(record, &mut at)?);
                }
            }
        }
        tags.push((definition.tag, values));
    }
    Ok(Entry { name, tags })
}

/// How many values a tag of an entry has.
#[derive(Debug, Clone, Copy)]
enum Count {
    /// This many entries of the tag's values per entry.
    Entries(usize),
    /// As many values as fit in this many bytes.
    Bytes(usize),
}

/// Add the strings of the `number`th `CNCX` record `record` to `strings`.
fn read_strings(record: &[u8], number: usize, strings: &mut HashMap<u32, String>) {
    let base = u32::try_from(number)
        .unwrap_or(u32::MAX)
        .saturating_mul(0x10000);
    let mut at = 0;
    while at < record.len() {
        let start = at;
        let Ok(length) = forward_integer(record, &mut at) else {
            break;
        };
        let Some(text) = record.get(at..at + length as usize) else {
            break;
        };
        at += length as usize;
        let address = base + u32::try_from(start).unwrap_or(u32::MAX);
        strings.insert(address, String::from_utf8_lossy(text).into_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobi::tests::builder::{index_data as data, index_header as header};

    #[test]
    fn entries_and_strings_are_read() -> Result<(), FormatError> {
        // Tag 1: one value, mask 1; tag 6: two values per entry, mask 2; tag 3: values given by
        // a byte count (mask 0x0C, both bits set).
        let tags = [[1, 1, 1, 0], [6, 2, 2, 0], [3, 1, 0x0C, 0], [0, 0, 0, 1]];
        // The byte count of tag 3 comes first, then the values tag by tag.
        let first: &[u8] = &[
            2, b'0', b'1', 0x0F, 0x83, 0x85, 0x82, 0x81, 0x83, 0x01, 0x80,
        ];
        let second: &[u8] = &[1, b'x', 0x01, 0x87];
        let records_owned = [
            header(&tags, 1, 1, 1),
            data(&[first, second]),
            // CNCX: "Hi" at 0, then "Yo" at 3.
            vec![0x82, b'H', b'i', 0x82, b'Y', b'o'],
        ];
        let records: Vec<&[u8]> = records_owned.iter().map(Vec::as_slice).collect();

        let index = read_index(&records, 0)?;

        assert_eq!(index.entries.len(), 2);
        let entry = &index.entries[0];
        assert_eq!(entry.name, b"01");
        assert_eq!(entry.value(1), Some(5));
        assert_eq!(entry.values(6), [2, 1]);
        // The byte count was 3: 0x83 (one byte) and 0x01 0x80 (two bytes, 128).
        assert_eq!(entry.values(3), [3, 128]);
        assert_eq!(index.entries[1].values(1), [7]);
        assert_eq!(index.entries[1].values(6), &[] as &[u32]);
        assert_eq!(index.strings.get(&0).map(String::as_str), Some("Hi"));
        assert_eq!(index.strings.get(&3).map(String::as_str), Some("Yo"));
        Ok(())
    }

    #[test]
    fn damaged_indexes_are_refused() {
        let records: [&[u8]; 1] = [b"NOPE"];
        assert!(read_index(&records, 0).is_err());
        assert!(read_index(&records, 5).is_err());
    }
}
