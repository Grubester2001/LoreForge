//! Small XML helpers shared by the format modules.

use std::borrow::Cow;

use encoding_rs::{Encoding, UTF_8};

/// Append `text` escaped for use as XML element content.
pub(crate) fn push_text(out: &mut String, text: &str) {
    push_escaped(out, text, false);
}

/// Append `value` escaped for use inside a double-quoted XML attribute.
pub(crate) fn push_attribute(out: &mut String, value: &str) {
    push_escaped(out, value, true);
}

fn push_escaped(out: &mut String, text: &str, attribute: bool) {
    let bytes = text.as_bytes();
    // Element content with no control characters to drop (the usual case) needs only `&`, `<`
    // and `>` escaped, which `memchr3` finds many bytes at a time. The check for controls has no
    // early exit, so the compiler can test many bytes at once too.
    let has_controls = bytes.iter().fold(false, |found, &byte| {
        found | (byte < b' ' && !matches!(byte, b'\t' | b'\n' | b'\r'))
    });
    if !attribute && !has_controls {
        let mut unwritten = 0;
        for at in memchr::memchr3_iter(b'&', b'<', b'>', bytes) {
            out.push_str(&text[unwritten..at]);
            out.push_str(match bytes[at] {
                b'&' => "&amp;",
                b'<' => "&lt;",
                _ => "&gt;",
            });
            unwritten = at + 1;
        }
        out.push_str(&text[unwritten..]);
        return;
    }
    let mut unwritten = 0;
    // Every character that needs escaping is ASCII, and in UTF-8 no byte of a longer character
    // is below 0x80, so scanning bytes finds them and every offset found is a character boundary.
    for (offset, byte) in text.bytes().enumerate() {
        let replacement = match byte {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' if attribute => "&quot;",
            b'\n' if attribute => "&#10;",
            // Control characters other than tab, newline and carriage return are not allowed in
            // XML 1.0 at all, so they are dropped.
            control if control < b' ' && !matches!(control, b'\t' | b'\n' | b'\r') => "",
            _ => continue,
        };
        out.push_str(&text[unwritten..offset]);
        out.push_str(replacement);
        unwritten = offset + 1;
    }
    out.push_str(&text[unwritten..]);
}

/// The text a predefined entity (`amp`, `lt`, `gt`, `quot`, `apos`) stands for.
pub(crate) fn predefined_entity(name: &str) -> Option<&'static str> {
    Some(match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        _ => return None,
    })
}

/// An XML document's text: decoded by its byte-order mark, else the encoding its XML
/// declaration names, else as UTF-8 if it is valid UTF-8 (a character cut off at the end
/// aside) and as `fallback` if not. Bytes the encoding cannot decode become U+FFFD.
pub(crate) fn decode_xml<'a>(bytes: &'a [u8], fallback: &'static Encoding) -> Cow<'a, str> {
    if let Some((encoding, bom_length)) = Encoding::for_bom(bytes) {
        return encoding.decode_without_bom_handling(&bytes[bom_length..]).0;
    }
    let encoding = declared_encoding(bytes).unwrap_or_else(|| {
        // `error_len` is `None` when the only problem is a character cut off at the end, as
        // when only the start of a document is read.
        if std::str::from_utf8(bytes).map_or_else(|error| error.error_len().is_none(), |_| true) {
            UTF_8
        } else {
            fallback
        }
    });
    encoding.decode_without_bom_handling(bytes).0
}

/// The encoding named in the XML declaration at the start of `bytes`, if any is recognised.
fn declared_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    let start = bytes.iter().position(|byte| !byte.is_ascii_whitespace())?;
    let declaration = bytes[start..].strip_prefix(b"<?xml")?;
    let declaration = &declaration[..memchr::memmem::find(declaration, b"?>")?];
    let at = memchr::memmem::find(declaration, b"encoding")?;
    let rest = declaration[at + b"encoding".len()..].trim_ascii_start();
    let rest = rest.strip_prefix(b"=")?.trim_ascii_start();
    let (&quote, rest) = rest.split_first()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let label = &rest[..memchr::memchr(quote, rest)?];
    // A UTF-16 label in a document without a byte-order mark cannot be right: the declaration
    // was just read as ASCII.
    Encoding::for_label(label).map(Encoding::output_encoding)
}

/// Where the text after the XML declaration starts (0 without one).
pub(crate) fn declaration_end(text: &str) -> usize {
    let trimmed = text.trim_start();
    if !trimmed.starts_with("<?xml") {
        return 0;
    }
    let start = text.len() - trimmed.len();
    trimmed.find("?>").map_or(0, |end| start + end + 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_text_and_attributes() {
        let mut text = String::new();
        push_text(&mut text, "a<b> & \"c\"\u{1}");
        let mut attribute = String::new();
        push_attribute(&mut attribute, "x\"y\nz");

        assert_eq!(text, "a&lt;b&gt; &amp; \"c\"");
        assert_eq!(attribute, "x&quot;y&#10;z");
        assert_eq!(predefined_entity("apos"), Some("'"));
        assert_eq!(predefined_entity("nbsp"), None);
    }
}
