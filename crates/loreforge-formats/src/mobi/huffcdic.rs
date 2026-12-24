//! HUFF/CDIC compression, which Amazon's own Kindle tools use for MOBI text.
//!
//! The text is a stream of Huffman codes, read most significant bit first. Each code names a
//! phrase of a dictionary spread over `CDIC` records; a phrase is either literal text or itself
//! compressed the same way. The `HUFF` record holds two tables: one by a code's first byte
//! (giving its length when that byte decides it, and the largest code of that length), and one
//! with the smallest and largest code of each length, for codes the first byte does not decide.
//! The phrase a code names is counted down from the largest code of its length.
//!
//! The dictionary is expanded once, so every record can then be decompressed on its own core.

use std::borrow::Cow;

use super::book::read_u32;
use crate::FormatError;

/// How deeply compressed phrases may name other compressed phrases; real dictionaries nest a
/// few levels, and a damaged one could otherwise recurse without end.
const MAX_NESTING: usize = 32;
/// The most text one phrase expands to: a phrase never holds more than a text record.
const MAX_PHRASE_TEXT: usize = 8192;
/// The most text the whole dictionary expands to, so a damaged dictionary cannot fill memory.
const MAX_DICTIONARY_TEXT: usize = 64 << 20;
/// The longest code, in bits.
const MAX_CODE_LENGTH: usize = 32;

/// What a code's first byte says about it.
#[derive(Debug, Clone, Copy, Default)]
struct FirstByte {
    /// The code's length in bits, or the shortest it can be; 0 for a byte no code starts with.
    length: usize,
    /// Whether the length is decided (else longer lengths are tried in turn).
    decided: bool,
    /// The largest code of that length, left-aligned in 32 bits.
    max_code: u64,
}

/// A HUFF/CDIC decompressor: the code tables and every phrase, expanded.
#[derive(Debug)]
pub(super) struct HuffCdic<'a> {
    /// By a code's first byte.
    first_bytes: [FirstByte; 256],
    /// The smallest code of each length (index 1 to 32), left-aligned in 32 bits.
    min_codes: [u64; MAX_CODE_LENGTH + 1],
    /// The largest code of each length, left-aligned in 32 bits.
    max_codes: [u64; MAX_CODE_LENGTH + 1],
    /// Every phrase's text; literal phrases borrow the `CDIC` record.
    phrases: Vec<Cow<'a, [u8]>>,
}

/// The error for a damaged `HUFF` or `CDIC` record.
fn damaged() -> FormatError {
    FormatError::Invalid {
        format: "MOBI",
        reason: "the book's HUFF/CDIC dictionary is damaged",
    }
}

impl<'a> HuffCdic<'a> {
    /// The decompressor for the `HUFF` record and the `CDIC` records after it, `records`.
    ///
    /// # Errors
    ///
    /// [`FormatError::Invalid`] if the first record is not a `HUFF` record with both tables.
    pub(super) fn new(records: &[&'a [u8]]) -> Result<Self, FormatError> {
        let (&huff, dictionaries) = records.split_first().ok_or_else(damaged)?;
        if !huff.starts_with(b"HUFF") {
            return Err(damaged());
        }
        let table = |at: usize, count: usize| -> Result<Vec<u64>, FormatError> {
            let start = read_u32(huff, at).ok_or_else(damaged)? as usize;
            (0..count)
                .map(|entry| read_u32(huff, start + 4 * entry).map(u64::from))
                .collect::<Option<_>>()
                .ok_or_else(damaged)
        };
        let by_first_byte = table(8, 256)?;
        let by_length = table(12, 2 * MAX_CODE_LENGTH)?;

        let mut first_bytes = [FirstByte::default(); 256];
        for (entry, &value) in first_bytes.iter_mut().zip(&by_first_byte) {
            // The low 5 bits are the length, bit 7 says it is decided and the top 24 bits are
            // the largest code's first bits.
            let length = (value & 0x1F) as usize;
            if length > 0 {
                *entry = FirstByte {
                    length,
                    decided: value & 0x80 != 0,
                    max_code: (((value >> 8) + 1) << (32 - length)) - 1,
                };
            }
        }
        let mut min_codes = [0; MAX_CODE_LENGTH + 1];
        let mut max_codes = [0; MAX_CODE_LENGTH + 1];
        for length in 1..=MAX_CODE_LENGTH {
            let shift = 32 - length;
            min_codes[length] = by_length[2 * (length - 1)] << shift;
            max_codes[length] = ((by_length[2 * (length - 1) + 1] + 1) << shift) - 1;
        }
        let mut decompressor = Self {
            first_bytes,
            min_codes,
            max_codes,
            phrases: Vec::new(),
        };
        decompressor.phrases = decompressor.expand(&raw_phrases(dictionaries));
        Ok(decompressor)
    }

    /// Every phrase of `raw` (its stored bytes and whether they are literal), expanded.
    fn expand(&self, raw: &[(&'a [u8], bool)]) -> Vec<Cow<'a, [u8]>> {
        let mut expanded: Vec<Option<Cow<'a, [u8]>>> = vec![None; raw.len()];
        let mut budget = MAX_DICTIONARY_TEXT;
        for index in 0..raw.len() {
            self.expand_phrase(index, raw, &mut expanded, &mut budget, 0);
        }
        expanded
            .into_iter()
            .map(Option::unwrap_or_default)
            .collect()
    }

    /// Expand phrase `index` (and the phrases it names) into `expanded`, spending `budget`.
    fn expand_phrase(
        &self,
        index: usize,
        raw: &[(&'a [u8], bool)],
        expanded: &mut [Option<Cow<'a, [u8]>>],
        budget: &mut usize,
        nesting: usize,
    ) {
        if expanded[index].is_some() {
            return;
        }
        let (data, literal) = raw[index];
        if literal {
            expanded[index] = Some(Cow::Borrowed(data));
            return;
        }
        // Marked empty while it is expanded, so a phrase that names itself stops there.
        expanded[index] = Some(Cow::Borrowed(&[]));
        let mut text = Vec::new();
        for code in self.codes(data) {
            if code >= raw.len() {
                continue;
            }
            if nesting < MAX_NESTING {
                self.expand_phrase(code, raw, expanded, budget, nesting + 1);
            }
            let phrase = expanded[code].as_deref().unwrap_or_default();
            let room = MAX_PHRASE_TEXT.min(*budget).saturating_sub(text.len());
            text.extend_from_slice(&phrase[..phrase.len().min(room)]);
            if text.len() >= MAX_PHRASE_TEXT.min(*budget) {
                break;
            }
        }
        *budget -= text.len();
        expanded[index] = Some(Cow::Owned(text));
    }

    /// The phrase numbers the codes in `data` name.
    fn codes<'data>(&'data self, data: &'data [u8]) -> Codes<'data> {
        Codes {
            tables: self,
            data,
            bit: 0,
            bits: data.len() * 8,
        }
    }

    /// Decompress `data` into `out`, returning how many bytes it wrote; text that does not fit
    /// is dropped, and codes naming phrases the dictionary lacks are skipped.
    pub(super) fn decompress_into(&self, data: &[u8], out: &mut [u8]) -> usize {
        let mut written = 0;
        for code in self.codes(data) {
            let Some(phrase) = self.phrases.get(code) else {
                continue;
            };
            let length = phrase.len().min(out.len() - written);
            out[written..written + length].copy_from_slice(&phrase[..length]);
            written += length;
            if written == out.len() {
                break;
            }
        }
        written
    }
}

/// The phrases of the `CDIC` records `records`, each its stored bytes and whether they are
/// literal text. Each record holds up to `1 << bits` phrases of the dictionary's total; a damaged
/// phrase is empty.
fn raw_phrases<'a>(records: &[&'a [u8]]) -> Vec<(&'a [u8], bool)> {
    let mut phrases = Vec::new();
    for &record in records {
        if !record.starts_with(b"CDIC") {
            break;
        }
        let (Some(header), Some(total), Some(bits)) = (
            read_u32(record, 4),
            read_u32(record, 8),
            read_u32(record, 12),
        ) else {
            break;
        };
        let header = header as usize;
        let left = (total as usize).saturating_sub(phrases.len());
        let count = left.min(1 << bits.min(16));
        phrases.extend((0..count).map(|number| {
            let at = header + 2 * number;
            let phrase = record.get(at..at + 2).and_then(|offset| {
                let start = header + usize::from(u16::from_be_bytes([offset[0], offset[1]]));
                let size = record.get(start..start + 2)?;
                let size = u16::from_be_bytes([size[0], size[1]]);
                let data = record.get(start + 2..start + 2 + usize::from(size & 0x7FFF))?;
                Some((data, size & 0x8000 != 0))
            });
            phrase.unwrap_or((&[], true))
        }));
    }
    phrases
}

/// The phrase numbers a stream of codes names.
#[derive(Debug)]
struct Codes<'a> {
    /// The code tables.
    tables: &'a HuffCdic<'a>,
    /// The stream.
    data: &'a [u8],
    /// How many bits have been read.
    bit: usize,
    /// How many bits the stream holds.
    bits: usize,
}

impl Codes<'_> {
    /// The 32 bits starting at bit `self.bit`, zeros past the end.
    fn peek(&self) -> u64 {
        let byte = self.bit / 8;
        // Eight bytes at once where they exist; the stream's last bytes are padded with zeros.
        let window = self.data.get(byte..byte + 8).map_or_else(
            || {
                (0..8).fold(0, |window, offset| {
                    window << 8 | u64::from(self.data.get(byte + offset).copied().unwrap_or(0))
                })
            },
            |bytes| u64::from_be_bytes(bytes.try_into().expect("eight bytes")),
        );
        (window << (self.bit % 8)) >> 32
    }
}

impl Iterator for Codes<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        let code = self.peek();
        let first = self.tables.first_bytes[(code >> 24) as usize];
        let mut length = first.length;
        if length == 0 {
            return None;
        }
        let mut max_code = first.max_code;
        if !first.decided {
            while length < MAX_CODE_LENGTH && code < self.tables.min_codes[length] {
                length += 1;
            }
            max_code = self.tables.max_codes[length];
        }
        if self.bit + length > self.bits {
            return None;
        }
        self.bit += length;
        // A code above the largest of its length is damage; it ends the stream.
        let phrase = max_code.checked_sub(code)? >> (32 - length);
        usize::try_from(phrase).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobi::tests::builder::{huff_cdic, huff_compress};

    /// The text `data` decompresses to with the dictionary in `records`.
    fn decompress(records: &[Vec<u8>], data: &[u8]) -> Vec<u8> {
        let records: Vec<&[u8]> = records.iter().map(Vec::as_slice).collect();
        let decompressor = HuffCdic::new(&records).expect("the dictionary reads");
        let mut out = vec![0; MAX_PHRASE_TEXT];
        let written = decompressor.decompress_into(data, &mut out);
        out.truncate(written);
        out
    }

    #[test]
    fn literal_compressed_and_nested_phrases_expand() {
        let records = huff_cdic();
        let text = b"the keeper of the light, the keeper.";

        let data = huff_compress(text);

        // Words are phrases, so the codes are fewer than the bytes.
        assert!(data.len() < text.len());
        assert_eq!(decompress(&records, &data), text);
    }

    #[test]
    fn codes_longer_than_a_byte_are_read() {
        let records = huff_cdic();
        // The builder's words take two-byte codes, its single bytes one-byte codes.
        let text = b"xthe keeper";

        assert_eq!(decompress(&records, &huff_compress(text)), text);
    }

    #[test]
    fn damaged_dictionaries_are_refused_or_read_as_far_as_they_go() {
        assert!(HuffCdic::new(&[b"HUFX".as_slice()]).is_err());
        assert!(HuffCdic::new(&[b"HUFF\0\0\0\x18".as_slice()]).is_err());
        let mut records = huff_cdic();
        // Cut the last dictionary record short: its phrases become empty, the others still read.
        let last = records.last_mut().expect("a CDIC record");
        last.truncate(20);
        let text = decompress(&records, &huff_compress(b"ab"));
        assert_eq!(text, b"ab");
    }

    #[test]
    fn phrases_that_name_themselves_stop() {
        // Phrase 0 ("the ", in the first dictionary record) made to name itself first.
        let mut records = huff_cdic();
        let cdic = &mut records[1];
        let header = 16;
        let offset = usize::from(u16::from_be_bytes([cdic[header], cdic[header + 1]]));
        // Phrase 0 is compressed; point its first code back at phrase 0 (code 0xFF0F names 0).
        let start = header + offset + 2;
        cdic[start] = 0xFF;
        cdic[start + 1] = 0x0F;

        // What is left of it is its last two codes, "e ".
        assert_eq!(decompress(&records, &[0xFF, 0x0F]), b"e ");
    }
}
