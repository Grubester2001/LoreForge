//! Small XML helpers shared by the format modules.

/// Append `text` escaped for use as XML element content.
pub(crate) fn push_text(out: &mut String, text: &str) {
    push_escaped(out, text, false);
}

/// Append `value` escaped for use inside a double-quoted XML attribute.
pub(crate) fn push_attribute(out: &mut String, value: &str) {
    push_escaped(out, value, true);
}

fn push_escaped(out: &mut String, text: &str, attribute: bool) {
    let mut unwritten = 0;
    for (offset, character) in text.char_indices() {
        let replacement = match character {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' if attribute => "&quot;",
            '\n' if attribute => "&#10;",
            // Control characters other than tab, newline and carriage return are not allowed in
            // XML 1.0 at all, so they are dropped.
            control if control < ' ' && !matches!(control, '\t' | '\n' | '\r') => "",
            _ => continue,
        };
        out.push_str(&text[unwritten..offset]);
        out.push_str(replacement);
        unwritten = offset + character.len_utf8();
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
