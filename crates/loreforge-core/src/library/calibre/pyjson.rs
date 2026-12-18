//! JSON written exactly as Python's `json.dumps` writes it, the way Calibre stores JSON:
//! [`to_string`] for values inside `metadata.opf` backups and [`to_pref_string`] for library
//! preferences.
//!
//! The differences from `serde_json`'s compact output: `", "` and `": "` separators, and floats
//! in Python's `repr` form (`2.0` keeps its `.0`, `1e16` is written `1e+16`). Object keys keep
//! their order, because the `preserve_order` feature of `serde_json` is enabled.

use std::fmt::Write as _;
use std::io;

use serde_json::Value;
use serde_json::ser::{Formatter, PrettyFormatter, Serializer};

/// Serialize `value` the way Python's `json.dumps(value, ensure_ascii=False)` does.
pub(super) fn to_string(value: &Value) -> String {
    let mut out = Vec::with_capacity(128);
    let mut serializer = Serializer::with_formatter(&mut out, PythonFormatter);
    // `serde::Serialize` is implemented by `Value`; writing to a Vec cannot fail.
    if serde::Serialize::serialize(value, &mut serializer).is_err() {
        return String::new();
    }
    // serde_json only ever writes UTF-8.
    String::from_utf8(out).unwrap_or_default()
}

/// Serialize `value` the way Calibre stores library preferences, as Python's
/// `json.dumps(value, indent=2)` does: two-space indentation, `": "` after keys, and every
/// non-ASCII character escaped as `\uXXXX` (UTF-16 code units, lower-case hex). Keys are written
/// in the order `value` holds them. Preferences hold no floats, so floats are not converted to
/// Python's form here.
pub(super) fn to_pref_string(value: &Value) -> String {
    let mut out = Vec::with_capacity(256);
    let mut serializer = Serializer::with_formatter(&mut out, PrettyFormatter::with_indent(b"  "));
    if serde::Serialize::serialize(value, &mut serializer).is_err() {
        return String::new();
    }
    let pretty = String::from_utf8(out).unwrap_or_default();
    if pretty.is_ascii() {
        return pretty;
    }
    // Non-ASCII characters only occur inside JSON strings, where an escape means the same.
    let mut escaped = String::with_capacity(pretty.len() + 16);
    for character in pretty.chars() {
        if character.is_ascii() {
            escaped.push(character);
        } else {
            let mut units = [0_u16; 2];
            for unit in character.encode_utf16(&mut units) {
                // `write!` into a String cannot fail, so its `Result` is ignored.
                let _ = write!(escaped, "\\u{unit:04x}");
            }
        }
    }
    escaped
}

/// A float in Python's `repr` form: the shortest digits that read back as the same number, in
/// plain notation for exponents from -4 to 15 and scientific notation outside that range.
///
/// # Examples
///
/// `2.0` gives `"2.0"`, `0.1` gives `"0.1"`, `1e16` gives `"1e+16"` and `0.00001` gives
/// `"1e-05"`.
pub(super) fn float_repr(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    // `{:e}` gives the shortest round-trip digits, e.g. "1.5e0", "-2e16" or "1e-5".
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or_default();
    let (sign, mantissa) = mantissa
        .strip_prefix('-')
        .map_or(("", mantissa), |rest| ("-", rest));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();

    if !(-4..16).contains(&exponent) {
        let (first, rest) = digits.split_at(1);
        let fraction = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!(
            "{sign}{first}{fraction}e{exponent_sign}{:02}",
            exponent.unsigned_abs()
        );
    }
    // Plain notation: the decimal point goes after `exponent + 1` digits.
    let point = exponent + 1;
    if point <= 0 {
        let zeros = "0".repeat(usize::try_from(-point).unwrap_or_default());
        return format!("{sign}0.{zeros}{digits}");
    }
    let point = usize::try_from(point).unwrap_or_default();
    if digits.len() <= point {
        let zeros = "0".repeat(point - digits.len());
        format!("{sign}{digits}{zeros}.0")
    } else {
        let (whole, fraction) = digits.split_at(point);
        format!("{sign}{whole}.{fraction}")
    }
}

/// `serde_json` formatter producing Python's separators and float format.
struct PythonFormatter;

impl Formatter for PythonFormatter {
    fn begin_array_value<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_value<W: ?Sized + io::Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }

    fn write_f64<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        writer.write_all(float_repr(value).as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn floats_match_python_repr() {
        // Each pair is a value and Python's repr of it.
        let cases = [
            (2.0, "2.0"),
            (2.5, "2.5"),
            (-1.25, "-1.25"),
            (0.1, "0.1"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (123_456_789_012_345.0, "123456789012345.0"),
            (1e16, "1e+16"),
            (1.5e300, "1.5e+300"),
            (0.1 + 0.2, "0.30000000000000004"),
        ];
        for (value, python) in cases {
            assert_eq!(float_repr(value), python, "{value:e}");
        }
    }

    #[test]
    fn layout_matches_python_dumps() {
        let value = json!({
            "b": [1, 2.0, "é", null, true],
            "a": {"x": "q\"\n\u{1}"},
            "empty": {},
            "list": []
        });

        assert_eq!(
            to_string(&value),
            r#"{"b": [1, 2.0, "é", null, true], "a": {"x": "q\"\n\u0001"}, "empty": {}, "list": []}"#
        );
    }

    #[test]
    fn preferences_match_python_indented_ascii_dumps() {
        let value = json!({"Ärger": ["\u{1d11e}", {}], "a": []});

        assert_eq!(
            to_pref_string(&value),
            "{\n  \"\\u00c4rger\": [\n    \"\\ud834\\udd1e\",\n    {}\n  ],\n  \"a\": []\n}"
        );
    }
}
