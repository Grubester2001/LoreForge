//! The text of a MOBI book: its text records with their trailing entries removed, each
//! decompressed (Palm DOC compression, or none), joined in order.
//!
//! Palm DOC compression is a simple LZ77: a byte 1 to 8 copies that many literal bytes, 9 to
//! 0x7F (and 0) is itself, 0x80 to 0xBF starts a two-byte back-reference (11 bits of distance,
//! 3 bits of length less 3), and 0xC0 to 0xFF is a space followed by the byte `^ 0x80`.

use rayon::prelude::*;

use crate::FormatError;

/// The compression code of records stored as they are.
pub(super) const NO_COMPRESSION: u16 = 1;
/// The compression code of Palm DOC compression.
pub(super) const PALM_DOC: u16 = 2;
/// The compression code of HUFF/CDIC compression, which Amazon's own tools use.
pub(super) const HUFF_CDIC: u16 = 17480;
/// The most text a record is given room for once decompressed: MOBI text records hold 4096
/// bytes, and twice that leaves room for a producer that overfills them.
const MAX_RECORD_TEXT: usize = 8192;
/// The most Palm DOC expands data: a two-byte back-reference gives up to 10 bytes.
const MAX_EXPANSION: usize = 5;

/// The text of a book whose text records are `records`, compressed with `compression`, with the
/// trailing entries `extra_flags` describes; at most `length` bytes, the length the header gives.
/// The records are decompressed on every core.
///
/// # Errors
///
/// [`FormatError::Unsupported`] for HUFF/CDIC or an unknown compression.
pub(super) fn book_text(
    records: &[&[u8]],
    compression: u16,
    extra_flags: u16,
    length: usize,
) -> Result<Vec<u8>, FormatError> {
    if !matches!(compression, NO_COMPRESSION | PALM_DOC) {
        return Err(FormatError::Unsupported {
            format: "MOBI",
            reason: if compression == HUFF_CDIC {
                "HUFF/CDIC compressed text"
            } else {
                "an unknown text compression"
            },
        });
    }
    let texts: Vec<&[u8]> = records
        .iter()
        .map(|record| without_trailing_entries(record, extra_flags))
        .collect();
    // Each record gets a slot as long as its text could be, all in one buffer, so the records
    // are decompressed on every core straight into place and the whole text is never copied to
    // a second buffer (with 20 MB books, filling fresh memory costs more than decompressing).
    let room = |data: &[u8]| {
        if compression == PALM_DOC {
            data.len()
                .saturating_mul(MAX_EXPANSION)
                .min(MAX_RECORD_TEXT)
        } else {
            data.len()
        }
    };
    let mut text = vec![0; texts.iter().map(|data| room(data)).sum()];
    let mut slots = Vec::with_capacity(texts.len());
    let mut rest = text.as_mut_slice();
    for data in &texts {
        // `take` moves the slice out of `rest`, so its halves can outlive this iteration.
        let (slot, after) = std::mem::take(&mut rest).split_at_mut(room(data));
        slots.push(slot);
        rest = after;
    }
    let sizes: Vec<usize> = slots
        .into_par_iter()
        .zip(texts.par_iter())
        .map(|(slot, data)| {
            if compression == PALM_DOC {
                decompress_into(data, slot)
            } else {
                slot.copy_from_slice(data);
                data.len()
            }
        })
        .collect();
    // Close the gaps the slots left, moving the text within the buffer.
    let mut end = 0;
    let mut start = 0;
    for (data, size) in texts.iter().zip(sizes) {
        text.copy_within(start..start + size, end);
        end += size;
        start += room(data);
    }
    text.truncate(end.min(length));
    Ok(text)
}

/// `record` without the trailing entries the header's extra data flags (`flags`) say every text
/// record ends with: one entry, sized by a backward variable-width integer, per flag bit above
/// the lowest; then, if the lowest bit is set, the bytes of a character cut off at the record's
/// end.
pub(super) fn without_trailing_entries(record: &[u8], flags: u16) -> &[u8] {
    let mut end = record.len();
    for bit in 1..16 {
        if flags & (1 << bit) != 0 {
            end = end.saturating_sub(backward_size(&record[..end]));
        }
    }
    if flags & 1 != 0
        && let Some(&last) = record[..end].last()
    {
        end = end.saturating_sub(usize::from(last & 3) + 1);
    }
    &record[..end]
}

/// The size stored at the end of `data` as a backward variable-width integer: up to four bytes
/// read from the end, 7 bits each, the first byte of the number marked by its high bit.
fn backward_size(data: &[u8]) -> usize {
    let mut size = 0;
    for (shift, &byte) in data.iter().rev().take(4).enumerate() {
        size |= usize::from(byte & 0x7F) << (7 * shift);
        if byte & 0x80 != 0 {
            break;
        }
    }
    size
}

/// Decompress the Palm DOC compressed `data` into `out`, returning how many bytes it wrote; text
/// that does not fit is dropped. Back-references reaching before the start are skipped, so
/// damaged data gives damaged text rather than an error.
fn decompress_into(data: &[u8], out: &mut [u8]) -> usize {
    let mut written = 0;
    let mut at = 0;
    while written < out.len()
        && let Some(&byte) = data.get(at)
    {
        at += 1;
        match byte {
            1..=8 => {
                let end = (at + usize::from(byte)).min(data.len());
                written = put(out, written, &data[at..end]);
                at = end;
            }
            0 | 9..=0x7F => {
                // Copy the whole run of literal bytes at once.
                let run = data[at..]
                    .iter()
                    .position(|&next| matches!(next, 1..=8 | 0x80..=0xFF))
                    .map_or(data.len(), |length| at + length);
                written = put(out, written, &data[at - 1..run]);
                at = run;
            }
            0x80..=0xBF => {
                let Some(&next) = data.get(at) else {
                    break;
                };
                at += 1;
                let pair = (usize::from(byte) << 8 | usize::from(next)) & 0x3FFF;
                let distance = pair >> 3;
                if distance == 0 || distance > written {
                    continue;
                }
                let length = ((pair & 7) + 3).min(out.len() - written);
                let start = written - distance;
                if distance >= length {
                    out.copy_within(start..start + length, written);
                } else {
                    // The copy overlaps what it writes, so bytes are copied one at a time, as
                    // the format intends (a run of repeats).
                    for offset in 0..length {
                        out[written + offset] = out[start + offset];
                    }
                }
                written += length;
            }
            0xC0..=0xFF => written = put(out, written, &[b' ', byte ^ 0x80]),
        }
    }
    written
}

/// Copy as much of `bytes` as fits into `out` after its first `written` bytes, returning how
/// many bytes of `out` are then written.
fn put(out: &mut [u8], written: usize, bytes: &[u8]) -> usize {
    let length = bytes.len().min(out.len() - written);
    out[written..written + length].copy_from_slice(&bytes[..length]);
    written + length
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `data` decompressed into a buffer with room for any text it could hold.
    fn decompress(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0; data.len() * MAX_EXPANSION];
        let written = decompress_into(data, &mut out);
        out.truncate(written);
        out
    }

    #[test]
    fn palm_doc_literals_runs_spaces_and_back_references_decompress() {
        // "ab", a run of three literal bytes, " c" as one byte (0x63 ^ 0x80), then a
        // back-reference 6 bytes back, 5 long.
        let pair: u16 = 0x8000 | (6 << 3) | (5 - 3);
        let [high, low] = pair.to_be_bytes();
        let data = [b'a', b'b', 3, b'x', b'y', b'z', 0xE3, high, low];

        assert_eq!(decompress(&data), b"abxyz cbxyz ");
    }

    #[test]
    fn text_that_does_not_fit_is_dropped() {
        let mut out = [0; 4];

        let written = decompress_into(&[b'a', b'b', 0xE3, b'd', b'e'], &mut out);

        assert_eq!((written, &out), (4, b"ab c"));
    }

    #[test]
    fn back_references_before_the_start_are_skipped() {
        let pair: u16 = 0x8000 | (9 << 3);
        let [high, low] = pair.to_be_bytes();
        assert_eq!(decompress(&[b'a', high, low, b'b']), b"ab");
    }

    #[test]
    fn trailing_entries_are_removed_by_their_sizes() {
        // Text, a multibyte entry of 2 bytes (last byte & 3 = 1), then an entry of 3 bytes whose
        // size is the backward integer 0x83.
        let record = [b'h', b'i', 0xE2, 0x01, 0xAA, 0xBB, 0x83];

        assert_eq!(without_trailing_entries(&record, 0b11), b"hi");
        assert_eq!(without_trailing_entries(&record, 0b10), &record[..4]);
        assert_eq!(without_trailing_entries(&record, 0), &record[..]);
    }

    #[test]
    fn records_join_in_order_up_to_the_text_length() -> Result<(), FormatError> {
        let records: [&[u8]; 2] = [b"Hello, ", b"world!!"];

        let text = book_text(&records, NO_COMPRESSION, 0, 13)?;

        assert_eq!(text, b"Hello, world!");
        assert!(matches!(
            book_text(&records, HUFF_CDIC, 0, 13),
            Err(FormatError::Unsupported { .. })
        ));
        Ok(())
    }
}
