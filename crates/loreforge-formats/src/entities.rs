//! Resolving character entities in text the way Calibre's `replace_entities` does.

use std::borrow::Cow;

use encoding_rs::WINDOWS_1252;
use quick_xml::escape::resolve_html5_entity;

/// Calibre's `replace_entities`: every `&name;` and `&#number;` that names a character replaced
/// by it, as Calibre does for MOBI titles and HTML metadata comments.
///
/// Numbers up to 255 are read as Windows-1252 bytes (`&#150;` is an en dash), as Calibre does.
#[must_use]
pub fn replace_entities(text: &str) -> Cow<'_, str> {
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
            // Bytes Windows-1252 leaves undefined decode to the character with that number.
            Ok(byte) => WINDOWS_1252
                .decode_without_bom_handling(&[byte])
                .0
                .chars()
                .next()
                .unwrap_or(char::from(byte)),
            Err(_) => char::from_u32(value).unwrap_or('?'),
        };
        return Some(Cow::Owned(character.to_string()));
    }
    resolve_html5_entity(name).map(Cow::Borrowed)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
