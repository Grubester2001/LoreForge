//! PDF objects: the values a PDF file is made of, and how to write them back.

use std::io::Write as _;

/// The number and generation of an indirect object, as in `12 0 R`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct ObjectId {
    /// Object number, at least 1 for real objects.
    pub(crate) number: u32,
    /// Generation number, 0 for objects never reused.
    pub(crate) generation: u16,
}

/// A PDF value. Streams are not values: their dictionary is, and the data is read separately.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Object {
    /// `null`.
    Null,
    /// `true` or `false`.
    Boolean(bool),
    /// A whole number.
    Integer(i64),
    /// A number with a decimal point.
    Real(f64),
    /// A string's bytes, escapes resolved; text strings are decoded by [`super::text`].
    String(Vec<u8>),
    /// A name's bytes without the slash, `#xx` escapes resolved.
    Name(Vec<u8>),
    /// `[ ... ]`.
    Array(Vec<Object>),
    /// `<< ... >>`.
    Dictionary(Dictionary),
    /// `12 0 R`.
    Reference(ObjectId),
}

/// A dictionary, keys in file order so a rewritten dictionary keeps its layout.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Dictionary(Vec<(Vec<u8>, Object)>);

impl Dictionary {
    /// The value of `key`; with duplicate keys, the first.
    pub(crate) fn get(&self, key: &[u8]) -> Option<&Object> {
        self.0
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    /// Set `key` to `value`, in place if present, else at the end.
    pub(crate) fn set(&mut self, key: &[u8], value: Object) {
        match self.0.iter_mut().find(|(name, _)| name == key) {
            Some(entry) => entry.1 = value,
            None => self.0.push((key.to_vec(), value)),
        }
    }

    /// Remove every entry for `key`.
    pub(crate) fn remove(&mut self, key: &[u8]) {
        self.0.retain(|(name, _)| name != key);
    }

    /// Append an entry while parsing (duplicates kept, as written).
    pub(crate) fn push(&mut self, key: Vec<u8>, value: Object) {
        self.0.push((key, value));
    }

    /// Entries in file order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&[u8], &Object)> {
        self.0.iter().map(|(name, value)| (name.as_slice(), value))
    }

    /// Whether `key` holds the name `name`, e.g. `/Type /XRef`.
    pub(crate) fn has_name(&self, key: &[u8], name: &[u8]) -> bool {
        self.get(key).and_then(Object::as_name) == Some(name)
    }

    /// The whole number at `key`.
    pub(crate) fn integer(&self, key: &[u8]) -> Option<i64> {
        self.get(key).and_then(Object::as_integer)
    }
}

impl Object {
    /// The number, if this is an integer.
    pub(crate) fn as_integer(&self) -> Option<i64> {
        match self {
            Self::Integer(value) => Some(*value),
            _ => None,
        }
    }

    /// The name's bytes, if this is a name.
    pub(crate) fn as_name(&self) -> Option<&[u8]> {
        match self {
            Self::Name(name) => Some(name),
            _ => None,
        }
    }

    /// The string's bytes, if this is a string.
    pub(crate) fn as_string(&self) -> Option<&[u8]> {
        match self {
            Self::String(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// The dictionary, if this is one.
    pub(crate) fn as_dictionary(&self) -> Option<&Dictionary> {
        match self {
            Self::Dictionary(dictionary) => Some(dictionary),
            _ => None,
        }
    }

    /// The items, if this is an array.
    pub(crate) fn as_array(&self) -> Option<&[Object]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The target, if this is a reference.
    pub(crate) fn as_reference(&self) -> Option<ObjectId> {
        match self {
            Self::Reference(id) => Some(*id),
            _ => None,
        }
    }

    /// Append the object in PDF syntax.
    pub(crate) fn write_to(&self, out: &mut Vec<u8>) {
        // `write!` into a `Vec<u8>` cannot fail, so its `io::Result` is discarded with `let _`.
        match self {
            Self::Null => out.extend_from_slice(b"null"),
            Self::Boolean(value) => out.extend_from_slice(if *value { b"true" } else { b"false" }),
            Self::Integer(value) => {
                let _ = write!(out, "{value}");
            }
            Self::Real(value) => write_real(*value, out),
            Self::String(bytes) => write_string(bytes, out),
            Self::Name(name) => write_name(name, out),
            Self::Array(items) => {
                out.push(b'[');
                for (position, item) in items.iter().enumerate() {
                    if position > 0 {
                        out.push(b' ');
                    }
                    item.write_to(out);
                }
                out.push(b']');
            }
            Self::Dictionary(dictionary) => dictionary.write_to(out),
            Self::Reference(id) => {
                let _ = write!(out, "{} {} R", id.number, id.generation);
            }
        }
    }
}

impl Dictionary {
    /// Append the dictionary in PDF syntax.
    pub(crate) fn write_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"<<");
        for (name, value) in &self.0 {
            write_name(name, out);
            out.push(b' ');
            value.write_to(out);
        }
        out.extend_from_slice(b">>");
    }
}

/// PDF has no exponent notation: write up to six decimals, trailing zeros dropped.
fn write_real(value: f64, out: &mut Vec<u8>) {
    let value = if value.is_finite() { value } else { 0.0 };
    let text = format!("{value:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    out.extend_from_slice(if text == "-0" { b"0" } else { text.as_bytes() });
}

/// A literal string when every byte is printable ASCII, else a hexadecimal string.
fn write_string(bytes: &[u8], out: &mut Vec<u8>) {
    if bytes.iter().all(|byte| (0x20..0x7F).contains(byte)) {
        out.push(b'(');
        for &byte in bytes {
            if matches!(byte, b'(' | b')' | b'\\') {
                out.push(b'\\');
            }
            out.push(byte);
        }
        out.push(b')');
    } else {
        out.push(b'<');
        for byte in bytes {
            let _ = write!(out, "{byte:02X}");
        }
        out.push(b'>');
    }
}

/// A name, with `#xx` escapes for bytes that are not regular printable characters.
fn write_name(name: &[u8], out: &mut Vec<u8>) {
    out.push(b'/');
    for &byte in name {
        if (0x21..0x7F).contains(&byte) && !super::parse::is_delimiter(byte) && byte != b'#' {
            out.push(byte);
        } else {
            let _ = write!(out, "#{byte:02X}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(object: &Object) -> String {
        let mut out = Vec::new();
        object.write_to(&mut out);
        String::from_utf8(out).expect("PDF syntax here is ASCII")
    }

    #[test]
    fn objects_write_in_pdf_syntax() {
        let mut dictionary = Dictionary::default();
        dictionary.set(b"Type", Object::Name(b"Catalog".to_vec()));
        dictionary.set(
            b"Kids",
            Object::Array(vec![
                Object::Reference(ObjectId {
                    number: 3,
                    generation: 0,
                }),
                Object::Real(1.5),
                Object::Real(-2.0),
                Object::Null,
            ]),
        );
        dictionary.set(b"A B", Object::String(b"x(y)\\".to_vec()));
        dictionary.set(b"Bin", Object::String(vec![0xFE, 0xFF, 0x00, 0x41]));

        assert_eq!(
            written(&Object::Dictionary(dictionary)),
            r"<</Type /Catalog/Kids [3 0 R 1.5 -2 null]/A#20B (x\(y\)\\)/Bin <FEFF0041>>>"
        );
    }

    #[test]
    fn dictionary_set_replaces_in_place() {
        let mut dictionary = Dictionary::default();
        dictionary.set(b"A", Object::Integer(1));
        dictionary.set(b"B", Object::Integer(2));
        dictionary.set(b"A", Object::Integer(3));
        dictionary.remove(b"B");

        assert_eq!(written(&Object::Dictionary(dictionary)), "<</A 3>>");
    }
}
