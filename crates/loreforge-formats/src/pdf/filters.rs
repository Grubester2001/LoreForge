//! Decoding stream data: the filters metadata, object and cross-reference streams use.

use std::io::Read as _;

use flate2::read::{DeflateDecoder, ZlibDecoder};

use super::object::{Dictionary, Object};

/// The most bytes a decoded stream may grow to. Metadata, object and cross-reference streams
/// are far smaller; the cap stops a small compressed stream from exhausting memory.
const MAX_DECODED: u64 = 256 * 1024 * 1024;

/// Why stream data could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FilterError {
    /// A filter this reader does not implement, e.g. `DCTDecode`.
    Unsupported(String),
    /// The data is not valid for its filter.
    Corrupt(&'static str),
}

/// Apply the filters named in `dictionary` (`/Filter`, `/DecodeParms`) to `data`.
pub(crate) fn decode(dictionary: &Dictionary, data: Vec<u8>) -> Result<Vec<u8>, FilterError> {
    let filters = list(dictionary.get(b"Filter").or_else(|| dictionary.get(b"F")));
    let parameters = list(
        dictionary
            .get(b"DecodeParms")
            .or_else(|| dictionary.get(b"DP")),
    );
    let mut data = data;
    for (position, filter) in filters.iter().enumerate() {
        let Some(name) = filter.as_name() else {
            return Err(FilterError::Corrupt("filter is not a name"));
        };
        let parameters = parameters
            .get(position)
            .and_then(|object| object.as_dictionary());
        data = match name {
            b"FlateDecode" | b"Fl" => predict(inflate(&data)?, parameters)?,
            b"ASCIIHexDecode" | b"AHx" => ascii_hex(&data)?,
            b"ASCII85Decode" | b"A85" => ascii85(&data)?,
            // Encryption is handled before filters; an identity crypt filter changes nothing.
            b"Crypt" => data,
            other => {
                return Err(FilterError::Unsupported(
                    String::from_utf8_lossy(other).into(),
                ));
            }
        };
    }
    Ok(data)
}

/// A filter entry as a list: a single name, an array of them, or nothing.
fn list(object: Option<&Object>) -> Vec<Object> {
    match object {
        Some(Object::Array(items)) => items.clone(),
        Some(Object::Null) | None => Vec::new(),
        Some(single) => vec![single.clone()],
    }
}

/// Inflate zlib data. Data with a bad header is tried as raw deflate, and a stream that breaks
/// off part way keeps what decoded, as PDF readers do.
fn inflate(data: &[u8]) -> Result<Vec<u8>, FilterError> {
    let mut decoded = Vec::with_capacity(data.len().saturating_mul(4));
    let zlib = ZlibDecoder::new(data)
        .take(MAX_DECODED)
        .read_to_end(&mut decoded);
    if zlib.is_ok() || !decoded.is_empty() {
        return Ok(decoded);
    }
    decoded.clear();
    let raw = DeflateDecoder::new(data)
        .take(MAX_DECODED)
        .read_to_end(&mut decoded);
    if raw.is_ok() || !decoded.is_empty() {
        Ok(decoded)
    } else {
        Err(FilterError::Corrupt("invalid deflate data"))
    }
}

/// Undo a Flate predictor (`/Predictor` 2 or 10-15), as cross-reference streams use.
fn predict(data: Vec<u8>, parameters: Option<&Dictionary>) -> Result<Vec<u8>, FilterError> {
    let Some(parameters) = parameters else {
        return Ok(data);
    };
    let value = |key: &[u8], default: i64| parameters.integer(key).unwrap_or(default);
    let predictor = value(b"Predictor", 1);
    if predictor < 2 {
        return Ok(data);
    }
    let colors = usize::try_from(value(b"Colors", 1)).unwrap_or(1).max(1);
    let bits = usize::try_from(value(b"BitsPerComponent", 8))
        .unwrap_or(8)
        .max(1);
    let columns = usize::try_from(value(b"Columns", 1)).unwrap_or(1).max(1);
    let row_length = (colors * bits * columns).div_ceil(8);
    let pixel = (colors * bits).div_ceil(8);
    if predictor == 2 {
        if bits != 8 {
            return Err(FilterError::Unsupported(
                "TIFF predictor below 8 bits".into(),
            ));
        }
        let mut data = data;
        for row in data.chunks_mut(row_length) {
            for index in pixel..row.len() {
                row[index] = row[index].wrapping_add(row[index - pixel]);
            }
        }
        return Ok(data);
    }
    // PNG predictors: every row starts with a byte naming its filter.
    let mut out = Vec::with_capacity(data.len());
    let mut previous = vec![0_u8; row_length];
    for encoded in data.chunks(row_length + 1) {
        let (&kind, row) = encoded
            .split_first()
            .ok_or(FilterError::Corrupt("empty predictor row"))?;
        let mut current = row.to_vec();
        current.resize(row_length, 0);
        for index in 0..row_length {
            let left = if index >= pixel {
                current[index - pixel]
            } else {
                0
            };
            let up = previous[index];
            let up_left = if index >= pixel {
                previous[index - pixel]
            } else {
                0
            };
            let base = match kind {
                0 => 0,
                1 => left,
                2 => up,
                // Average of left and up, computed without overflow.
                3 => u8::try_from(u16::midpoint(u16::from(left), u16::from(up))).unwrap_or(0),
                4 => paeth(left, up, up_left),
                _ => return Err(FilterError::Corrupt("unknown PNG predictor")),
            };
            current[index] = current[index].wrapping_add(base);
        }
        out.extend_from_slice(&current[..row.len().min(row_length)]);
        previous = current;
    }
    Ok(out)
}

/// The PNG Paeth predictor: whichever neighbour is closest to `left + up - up_left`.
fn paeth(left: u8, up: u8, up_left: u8) -> u8 {
    let estimate = i16::from(left) + i16::from(up) - i16::from(up_left);
    let distance = |value: u8| (estimate - i16::from(value)).abs();
    if distance(left) <= distance(up) && distance(left) <= distance(up_left) {
        left
    } else if distance(up) <= distance(up_left) {
        up
    } else {
        up_left
    }
}

/// `ASCIIHexDecode`: pairs of hex digits up to `>`, white space ignored.
fn ascii_hex(data: &[u8]) -> Result<Vec<u8>, FilterError> {
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut high: Option<u8> = None;
    for &byte in data {
        if byte == b'>' {
            break;
        }
        if super::parse::is_whitespace(byte) {
            continue;
        }
        let value = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return Err(FilterError::Corrupt("bad ASCIIHex digit")),
        };
        match high.take() {
            Some(high) => out.push(high << 4 | value),
            None => high = Some(value),
        }
    }
    if let Some(high) = high {
        out.push(high << 4);
    }
    Ok(out)
}

/// `ASCII85Decode`: groups of five characters `!`..`u` for four bytes, `z` for four zeros,
/// ending at `~>`.
fn ascii85(data: &[u8]) -> Result<Vec<u8>, FilterError> {
    let mut out = Vec::with_capacity(data.len() * 4 / 5);
    let mut group = [0_u8; 5];
    let mut filled = 0;
    for &byte in data {
        match byte {
            b'~' => break,
            b'z' if filled == 0 => out.extend_from_slice(&[0; 4]),
            b'!'..=b'u' => {
                group[filled] = byte - b'!';
                filled += 1;
                if filled == 5 {
                    out.extend_from_slice(&ascii85_group(group)?.to_be_bytes());
                    filled = 0;
                }
            }
            _ if super::parse::is_whitespace(byte) => {}
            _ => return Err(FilterError::Corrupt("bad ASCII85 character")),
        }
    }
    if filled > 1 {
        // A short last group is padded with the highest digit and truncated after decoding.
        group[filled..].fill(84);
        out.extend_from_slice(&ascii85_group(group)?.to_be_bytes()[..filled - 1]);
    }
    Ok(out)
}

fn ascii85_group(group: [u8; 5]) -> Result<u32, FilterError> {
    let value = group
        .iter()
        .fold(0_u64, |value, &digit| value * 85 + u64::from(digit));
    u32::try_from(value).map_err(|_| FilterError::Corrupt("ASCII85 group out of range"))
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::io::Write as _;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    use super::*;

    fn dictionary(entries: &[(&[u8], Object)]) -> Dictionary {
        let mut dictionary = Dictionary::default();
        for (key, value) in entries {
            dictionary.set(key, value.clone());
        }
        dictionary
    }

    fn name(text: &str) -> Object {
        Object::Name(text.as_bytes().to_vec())
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).expect("in memory");
        encoder.finish().expect("in memory")
    }

    #[test]
    fn flate_with_png_up_predictor() {
        // Two rows of three columns, each "Up"-filtered (type 2) against the row above.
        let encoded = zlib(&[2, 1, 2, 3, 2, 1, 1, 1]);
        let parameters = dictionary(&[
            (b"Predictor", Object::Integer(12)),
            (b"Columns", Object::Integer(3)),
        ]);
        let stream = dictionary(&[
            (b"Filter", name("FlateDecode")),
            (b"DecodeParms", Object::Dictionary(parameters)),
        ]);

        assert_eq!(decode(&stream, encoded), Ok(vec![1, 2, 3, 2, 3, 4]));
    }

    #[test]
    fn ascii_filters_chain() {
        let stream = dictionary(&[(
            b"Filter",
            Object::Array(vec![name("ASCIIHexDecode"), name("ASCII85Decode")]),
        )]);
        // ASCII85 for "Hello, world" (a short last group), wrapped once more in hex.
        let mut hex = String::new();
        for byte in "87cURD_*#TDfTZ)~>".bytes() {
            let _ = write!(hex, "{byte:02x}");
        }

        assert_eq!(
            decode(&stream, hex.into_bytes()),
            Ok(b"Hello, world".to_vec())
        );
    }

    #[test]
    fn unknown_filters_are_reported() {
        let stream = dictionary(&[(b"Filter", name("DCTDecode"))]);

        assert_eq!(
            decode(&stream, vec![1]),
            Err(FilterError::Unsupported("DCTDecode".into()))
        );
    }

    #[test]
    fn truncated_flate_keeps_what_decoded() {
        let mut encoded = zlib(&[7; 1000]);
        encoded.truncate(encoded.len() - 4);
        let stream = dictionary(&[(b"Filter", name("FlateDecode"))]);

        assert_eq!(decode(&stream, encoded).map(|data| data.len()), Ok(1000));
    }
}
