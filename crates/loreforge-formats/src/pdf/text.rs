//! PDF text strings and dates.

use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::{Offset, TimeZone};

/// `PDFDocEncoding` characters that differ from Latin-1: bytes 0x18-0x1F and 0x80-0xA0.
/// `None` marks bytes the encoding leaves undefined.
const LOW_SPECIALS: [char; 8] = [
    '\u{02D8}', '\u{02C7}', '\u{02C6}', '\u{02D9}', '\u{02DD}', '\u{02DB}', '\u{02DA}', '\u{02DC}',
];
const HIGH_SPECIALS: [Option<char>; 33] = [
    Some('\u{2022}'),
    Some('\u{2020}'),
    Some('\u{2021}'),
    Some('\u{2026}'),
    Some('\u{2014}'),
    Some('\u{2013}'),
    Some('\u{0192}'),
    Some('\u{2044}'),
    Some('\u{2039}'),
    Some('\u{203A}'),
    Some('\u{2212}'),
    Some('\u{2030}'),
    Some('\u{201E}'),
    Some('\u{201C}'),
    Some('\u{201D}'),
    Some('\u{2018}'),
    Some('\u{2019}'),
    Some('\u{201A}'),
    Some('\u{2122}'),
    Some('\u{FB01}'),
    Some('\u{FB02}'),
    Some('\u{0141}'),
    Some('\u{0152}'),
    Some('\u{0160}'),
    Some('\u{0178}'),
    Some('\u{017D}'),
    Some('\u{0131}'),
    Some('\u{0142}'),
    Some('\u{0153}'),
    Some('\u{0161}'),
    Some('\u{017E}'),
    None,
    Some('\u{20AC}'),
];

/// Decode a PDF text string: UTF-16 with a byte-order mark, UTF-8 with one (PDF 2.0), or
/// `PDFDocEncoding`.
pub(crate) fn decode(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, u16::from_be_bytes);
    }
    // Little-endian UTF-16 is not allowed, but some writers produce it.
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    bytes.iter().map(|&byte| pdf_doc_char(byte)).collect()
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| unit([pair[0], pair[1]]));
    char::decode_utf16(units)
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn pdf_doc_char(byte: u8) -> char {
    match byte {
        0x18..=0x1F => LOW_SPECIALS[usize::from(byte - 0x18)],
        0x80..=0xA0 => {
            HIGH_SPECIALS[usize::from(byte - 0x80)].unwrap_or(char::REPLACEMENT_CHARACTER)
        }
        0x7F | 0xAD => char::REPLACEMENT_CHARACTER,
        _ => char::from(byte),
    }
}

/// Encode text as a PDF text string: plain ASCII stays as it is, anything else becomes
/// UTF-16BE with a byte-order mark, which every PDF reader understands.
pub(crate) fn encode(text: &str) -> Vec<u8> {
    if text
        .bytes()
        .all(|byte| byte.is_ascii() && !matches!(byte, 0x18..=0x1F | 0x7F))
    {
        return text.as_bytes().to_vec();
    }
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.extend_from_slice(&[0xFE, 0xFF]);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_be_bytes());
    }
    bytes
}

/// Parse a PDF date, `D:YYYYMMDDHHmmSSOHH'mm'`, where everything after the year is optional.
/// A date without an offset is taken in `naive_zone`.
pub(crate) fn parse_date(text: &str, naive_zone: &TimeZone) -> Option<Timestamp> {
    let text = text.trim();
    let text = text.strip_prefix("D:").unwrap_or(text);
    let digits_end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, zone) = text.split_at(digits_end);
    if digits.len() < 4 || digits.len() % 2 != 0 || digits.len() > 14 {
        return None;
    }
    let field = |start: usize, default: i8| -> Option<i8> {
        digits
            .get(start..start + 2)
            .map_or(Some(default), |value| value.parse().ok())
    };
    let year: i16 = digits[..4].parse().ok()?;
    let datetime = DateTime::new(
        year,
        field(4, 1)?,
        field(6, 1)?,
        field(8, 0)?,
        field(10, 0)?,
        field(12, 0)?,
        0,
    )
    .ok()?;
    let zone = zone.trim();
    let offset = match zone.chars().next() {
        None => {
            return naive_zone
                .to_ambiguous_zoned_datetime(datetime)
                .compatible()
                .ok()
                .map(|zoned| zoned.timestamp());
        }
        Some('Z') => Offset::UTC,
        Some(sign @ ('+' | '-')) => {
            let numbers: String = zone[1..].chars().filter(char::is_ascii_digit).collect();
            let hours: i32 = numbers.get(..2)?.parse().ok()?;
            let minutes: i32 = numbers
                .get(2..4)
                .map_or(Some(0), |value| value.parse().ok())?;
            let seconds = (hours * 3600 + minutes * 60) * if sign == '-' { -1 } else { 1 };
            Offset::from_seconds(seconds).ok()?
        }
        Some(_) => return None,
    };
    offset.to_timestamp(datetime).ok()
}

/// Format a moment as a PDF date in UTC, e.g. `D:20261218134623+00'00'`.
pub(crate) fn format_date(moment: Timestamp) -> String {
    format!("D:{}+00'00'", moment.strftime("%Y%m%d%H%M%S"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_strings_decode_in_every_encoding() {
        assert_eq!(decode(b"Dune"), "Dune");
        assert_eq!(decode(&[0xFE, 0xFF, 0x00, 0x44, 0x00, 0xE9]), "D\u{e9}");
        assert_eq!(decode(&[0xEF, 0xBB, 0xBF, 0xC3, 0xA9]), "\u{e9}");
        assert_eq!(decode(&[0x93, 0xE9, 0x84]), "\u{FB01}\u{e9}\u{2014}");
    }

    #[test]
    fn encoding_round_trips() {
        for text in ["Dune", "Caf\u{e9} \u{1D11E}", ""] {
            assert_eq!(decode(&encode(text)), text);
        }
        assert_eq!(encode("Dune"), b"Dune");
    }

    #[test]
    fn dates_parse_with_and_without_offsets() {
        let local = TimeZone::fixed(jiff::tz::offset(-5));
        let parsed = |text: &str| parse_date(text, &local).map(|time| time.to_string());

        assert_eq!(
            parsed("D:20120807103000+02'00'").as_deref(),
            Some("2012-08-07T08:30:00Z")
        );
        assert_eq!(
            parsed("D:20120807103000Z").as_deref(),
            Some("2012-08-07T10:30:00Z")
        );
        assert_eq!(parsed("D:2012").as_deref(), Some("2012-01-01T05:00:00Z"));
        assert_eq!(
            parsed("D:20120807103000-0530").as_deref(),
            Some("2012-08-07T16:00:00Z")
        );
        assert_eq!(parsed("yesterday"), None);
    }

    #[test]
    fn dates_format_in_utc() {
        let moment: Timestamp = "2026-12-18T13:46:23Z".parse().expect("timestamp");

        assert_eq!(format_date(moment), "D:20261218134623+00'00'");
    }
}
