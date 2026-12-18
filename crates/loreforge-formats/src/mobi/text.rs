//! Text in MOBI headers: the two encodings MOBI files use, the clean-up Calibre applies to
//! every value it reads, and the Windows language codes in the MOBI header.

use std::borrow::Cow;

use quick_xml::escape::resolve_html5_entity;

/// How a MOBI file encodes its text, from the MOBI header's code page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Codec {
    /// Code page 65001.
    Utf8,
    /// Code page 1252, and what Calibre assumes for any other code page.
    Windows1252,
}

/// Windows-1252 bytes 0x80 to 0x9F; `None` where the code page leaves a byte undefined.
const WINDOWS_1252_HIGH: [Option<char>; 32] = [
    Some('\u{20ac}'),
    None,
    Some('\u{201a}'),
    Some('\u{0192}'),
    Some('\u{201e}'),
    Some('\u{2026}'),
    Some('\u{2020}'),
    Some('\u{2021}'),
    Some('\u{02c6}'),
    Some('\u{2030}'),
    Some('\u{0160}'),
    Some('\u{2039}'),
    Some('\u{0152}'),
    None,
    Some('\u{017d}'),
    None,
    None,
    Some('\u{2018}'),
    Some('\u{2019}'),
    Some('\u{201c}'),
    Some('\u{201d}'),
    Some('\u{2022}'),
    Some('\u{2013}'),
    Some('\u{2014}'),
    Some('\u{02dc}'),
    Some('\u{2122}'),
    Some('\u{0161}'),
    Some('\u{203a}'),
    Some('\u{0153}'),
    None,
    Some('\u{017e}'),
    Some('\u{0178}'),
];

impl Codec {
    /// The codec for a MOBI header code page.
    pub(crate) fn from_code_page(code_page: u32) -> Self {
        if code_page == 65001 {
            Self::Utf8
        } else {
            Self::Windows1252
        }
    }

    /// `bytes` as text; bytes that are not valid in the encoding become U+FFFD, as Python's
    /// `errors="replace"` does.
    pub(crate) fn decode(self, bytes: &[u8]) -> String {
        match self {
            // `from_utf8_lossy` borrows when the bytes are valid UTF-8; `into_owned` copies
            // them into a `String` either way.
            Self::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            Self::Windows1252 => bytes.iter().map(|&byte| windows_1252_char(byte)).collect(),
        }
    }

    /// `text` in the encoding; characters Windows-1252 lacks become `?`.
    pub(crate) fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Windows1252 => text.chars().map(windows_1252_byte).collect(),
        }
    }
}

/// The character for a Windows-1252 byte.
fn windows_1252_char(byte: u8) -> char {
    match byte {
        0x80..=0x9f => WINDOWS_1252_HIGH[usize::from(byte - 0x80)].unwrap_or('\u{fffd}'),
        // Every other byte is the Unicode character with the same number.
        _ => char::from(byte),
    }
}

/// The Windows-1252 byte for a character, or `?`.
fn windows_1252_byte(character: char) -> u8 {
    match u8::try_from(u32::from(character)) {
        Ok(byte) if !(0x80..=0x9f).contains(&byte) => byte,
        _ => WINDOWS_1252_HIGH
            .iter()
            .position(|&high| high == Some(character))
            // `position` is below 32, so the sum fits in a byte.
            .map_or(b'?', |index| 0x80 + u8::try_from(index).unwrap_or(0)),
    }
}

/// Calibre's `clean_ascii_chars`: control characters other than tab, line feed and carriage
/// return, and DEL, removed.
pub(crate) fn remove_controls(text: &mut String) {
    text.retain(|character| {
        !matches!(character, '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}')
    });
}

/// Calibre's `clean_xml_chars` after `clean_ascii_chars`: the non-characters U+FFFE and U+FFFF
/// removed (Rust strings cannot hold the surrogates it also removes).
pub(crate) fn remove_noncharacters(text: &mut String) {
    text.retain(|character| !matches!(character, '\u{fffe}' | '\u{ffff}'));
}

/// A field value as Calibre reads it from an EXTH record: decoded, control characters removed,
/// trimmed.
pub(crate) fn field(codec: Codec, bytes: &[u8]) -> String {
    let mut text = codec.decode(bytes);
    remove_controls(&mut text);
    let mut text = text.trim().to_owned();
    remove_noncharacters(&mut text);
    text
}

/// Calibre's `replace_entities`: every `&name;` and `&#number;` that names a character replaced
/// by it, as Calibre does for titles.
///
/// Numbers up to 255 are read as Windows-1252 bytes (`&#150;` is an en dash), as Calibre does.
pub(crate) fn replace_entities(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        // Calibre's pattern is `&(\S+?);`: at least one character, no white space, up to the
        // first semicolon.
        let name_end = after
            .char_indices()
            .find(|&(_, character)| character == ';' || character.is_whitespace())
            .filter(|&(index, character)| character == ';' && index > 0)
            .map(|(index, _)| index);
        let Some(name_end) = name_end else {
            out.push('&');
            rest = after;
            continue;
        };
        let name = &after[..name_end];
        if let Some(replacement) = entity(name) {
            out.push_str(&replacement);
        } else {
            // Not an entity: kept as written, semicolon included.
            out.push_str(&rest[start..=start + 1 + name_end]);
        }
        rest = &after[name_end + 1..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// The text an entity name stands for, as Calibre's `entity_to_unicode` resolves it.
fn entity(name: &str) -> Option<Cow<'static, str>> {
    match name {
        "apos" | "squot" => return Some(Cow::Borrowed("'")),
        "hellips" => return Some(Cow::Borrowed("\u{2026}")),
        _ => {}
    }
    if let Some(number) = name.strip_prefix('#') {
        let value = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => number.parse(),
        }
        .ok()?;
        let character = match u8::try_from(value) {
            Ok(byte) => match windows_1252_char(byte) {
                // An undefined byte falls back to the character with that number.
                '\u{fffd}' => char::from(byte),
                character => character,
            },
            Err(_) => char::from_u32(value).unwrap_or('?'),
        };
        return Some(Cow::Owned(character.to_string()));
    }
    resolve_html5_entity(name).map(Cow::Borrowed)
}

/// Windows primary language ids and the language Calibre's `mobi2iana` reports for each, by id.
const LANGUAGES_BY_ID: [(u8, &str); 75] = [
    (1, "ar"),
    (2, "bg"),
    (3, "ca"),
    (4, "zh"),
    (5, "cs"),
    (6, "da"),
    (7, "de"),
    (8, "el"),
    (9, "en"),
    (10, "es"),
    (11, "fi"),
    (12, "fr"),
    (13, "he"),
    (14, "hu"),
    (15, "is"),
    (16, "it"),
    (17, "ja"),
    (18, "ko"),
    (19, "nl"),
    (20, "no"),
    (21, "pl"),
    (22, "pt"),
    (23, "rm"),
    (24, "ro"),
    (25, "ru"),
    (26, "hr"),
    (27, "sk"),
    (28, "sq"),
    (29, "sv"),
    (30, "th"),
    (31, "tr"),
    (32, "ur"),
    (33, "id"),
    (34, "uk"),
    (35, "be"),
    (36, "sl"),
    (37, "et"),
    (38, "lv"),
    (39, "lt"),
    (41, "fa"),
    (42, "vi"),
    (43, "hy"),
    (44, "az"),
    (45, "eu"),
    (46, "wen"),
    (47, "mk"),
    (48, "st"),
    (49, "ts"),
    (50, "tn"),
    (52, "xh"),
    (53, "zu"),
    (54, "af"),
    (55, "ka"),
    (56, "fo"),
    (57, "hi"),
    (58, "mt"),
    (59, "se"),
    (62, "ms"),
    (63, "kk"),
    (65, "sw"),
    (67, "uz"),
    (68, "tt"),
    (69, "bn"),
    (70, "pa"),
    (71, "gu"),
    (72, "or"),
    (73, "ta"),
    (74, "te"),
    (75, "kn"),
    (76, "ml"),
    (77, "as"),
    (78, "mr"),
    (79, "sa"),
    (87, "kok"),
    (97, "ne"),
];

/// Serbian shares Croatian's id (26) and is told apart by sub-language 12.
const SERBIAN: u32 = (0x0c << 8) | 0x1a;

/// The language tag Calibre's `mobi2iana` gives the MOBI header's locale field (a Windows
/// language id in the low byte, a sub-language in the next): its primary language, or `und`
/// when the id is unknown.
pub(crate) fn locale_language(locale: u32) -> &'static str {
    if locale & 0xffff == SERBIAN {
        return "sr";
    }
    let id = locale & 0xff;
    LANGUAGES_BY_ID
        .iter()
        .find(|&&(language_id, _)| u32::from(language_id) == id)
        .map_or("und", |&(_, tag)| tag)
}

/// The MOBI header locale field for an ISO 639-1 code, as Calibre's `iana2mobi` writes it
/// (Serbian with its sub-language), or 0 for a language without a Windows id.
pub(crate) fn locale_for(iso_639_1: &str) -> u32 {
    if iso_639_1 == "sr" {
        return SERBIAN;
    }
    LANGUAGES_BY_ID
        .iter()
        .find(|&&(_, tag)| tag == iso_639_1)
        .map_or(0, |&(id, _)| u32::from(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_1252_round_trips() {
        let text = "Caf\u{e9} \u{20ac}5 \u{2014} \u{201c}q\u{201d}";
        let bytes = Codec::Windows1252.encode(text);
        assert_eq!(bytes, b"Caf\xe9 \x805 \x97 \x93q\x94");
        assert_eq!(Codec::Windows1252.decode(&bytes), text);
        assert_eq!(Codec::Windows1252.encode("\u{3042}"), b"?");
        assert_eq!(Codec::Windows1252.decode(b"\x81"), "\u{fffd}");
        assert_eq!(Codec::Utf8.decode(b"ok\xff"), "ok\u{fffd}");
    }

    #[test]
    fn fields_are_cleaned_like_calibre() {
        assert_eq!(field(Codec::Utf8, b" \x01Name\x7f\t "), "Name");
        assert_eq!(field(Codec::Utf8, "a\u{ffff}b".as_bytes()), "ab");
    }

    #[test]
    fn entities_are_replaced_like_calibre() {
        assert_eq!(replace_entities("Tom &amp; Jerry"), "Tom & Jerry");
        assert_eq!(
            replace_entities("&eacute;t&#233; &#x41;&#150;"),
            "\u{e9}t\u{e9} A\u{2013}"
        );
        assert_eq!(
            replace_entities("&bogus; & ; &; &#xZZ;"),
            "&bogus; & ; &; &#xZZ;"
        );
        assert_eq!(replace_entities("AT&T;x &apos;"), "AT&T;x '");
        assert!(matches!(replace_entities("plain"), Cow::Borrowed("plain")));
    }

    #[test]
    fn locales_follow_calibre_tables() {
        assert_eq!(locale_language(9), "en");
        assert_eq!(locale_language(0x0409), "en");
        assert_eq!(locale_language(26), "hr");
        assert_eq!(locale_language(0x0c1a), "sr");
        assert_eq!(locale_language(0x041a), "hr");
        assert_eq!(locale_language(0), "und");
        assert_eq!(locale_for("en"), 9);
        assert_eq!(locale_for("sr"), 0x0c1a);
        assert_eq!(locale_for("haw"), 0);
    }
}
