//! The archive comment of a RAR file (RAR 2.9 to 4.x, and RAR 5), as unrar finds it: in the
//! headers before the first file.
//!
//! Comments stored without compression are read; a compressed comment would need RAR's own
//! decompressor and is reported as unsupported. RAR 2.x comments inside the main header are
//! ignored, as Calibre's unrar ignores them. Archives whose headers are encrypted cannot be
//! read without the password.

use std::io::{Read, Seek, SeekFrom};

use flate2::Crc;

use crate::FormatError;

/// Signature of RAR 1.5 to 4.x archives.
pub(crate) const SIGNATURE4: &[u8; 7] = b"Rar!\x1a\x07\x00";
/// Signature of RAR 5 archives.
pub(crate) const SIGNATURE5: &[u8; 8] = b"Rar!\x1a\x07\x01\x00";
/// Largest header read; RAR 5 allows up to 2 MiB.
const MAX_HEADER: u64 = 2 << 20;
/// Largest comment read.
const MAX_COMMENT: u64 = 1 << 20;

fn invalid(reason: &'static str) -> FormatError {
    FormatError::Invalid {
        format: "CBR",
        reason,
    }
}

fn unsupported(reason: &'static str) -> FormatError {
    FormatError::Unsupported {
        format: "CBR",
        reason,
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(data);
    crc.sum()
}

/// `length` bytes from the reader's position.
fn read_bytes(reader: &mut impl Read, length: u64) -> Result<Vec<u8>, FormatError> {
    let mut data = Vec::new();
    // `take` stops at `length`; a shorter result means the archive is cut short.
    reader.take(length).read_to_end(&mut data)?;
    if data.len() as u64 != length {
        return Err(invalid("archive cut short"));
    }
    Ok(data)
}

/// The archive comment as UTF-8 text, or `None` without one.
///
/// # Errors
///
/// [`FormatError::Invalid`] if the headers are damaged, [`FormatError::Encrypted`] if they are
/// encrypted, [`FormatError::Unsupported`] for a compressed comment, and [`FormatError::Io`]
/// if the file cannot be read.
pub(crate) fn comment(reader: &mut (impl Read + Seek)) -> Result<Option<Vec<u8>>, FormatError> {
    let mut signature = [0; 8];
    reader.seek(SeekFrom::Start(0))?;
    reader
        .read_exact(&mut signature)
        .map_err(|_| invalid("too short for a RAR archive"))?;
    if &signature == SIGNATURE5 {
        comment5(reader)
    } else if signature.starts_with(SIGNATURE4) {
        comment4(reader)
    } else {
        Err(invalid("not a RAR archive"))
    }
}

/// A cursor over a RAR 5 header's bytes, reading its variable-length integers.
struct Fields<'data> {
    data: &'data [u8],
    position: usize,
}

impl<'data> Fields<'data> {
    /// RAR 5's variable-length integer: seven bits per byte, low bits first, the high bit
    /// set on every byte but the last.
    fn vint(&mut self) -> Result<u64, FormatError> {
        let mut value = 0_u64;
        for shift in (0..70).step_by(7) {
            let byte = *self
                .data
                .get(self.position)
                .ok_or_else(|| invalid("header cut short"))?;
            self.position += 1;
            value |= u64::from(byte & 0x7f).checked_shl(shift).unwrap_or(0);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(invalid("number too long"))
    }

    fn bytes(&mut self, length: u64) -> Result<&'data [u8], FormatError> {
        let length = usize::try_from(length).map_err(|_| invalid("header cut short"))?;
        let bytes = self
            .data
            .get(self.position..self.position.saturating_add(length))
            .ok_or_else(|| invalid("header cut short"))?;
        self.position += length;
        Ok(bytes)
    }

    fn u32(&mut self) -> Result<u32, FormatError> {
        let bytes = self.bytes(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
}

/// The variable-length integer at the reader's position, and its bytes.
fn read_vint(reader: &mut impl Read) -> Result<(u64, Vec<u8>), FormatError> {
    let mut encoded = Vec::with_capacity(3);
    let mut byte = [0];
    loop {
        reader
            .read_exact(&mut byte)
            .map_err(|_| invalid("archive cut short"))?;
        encoded.push(byte[0]);
        if byte[0] & 0x80 == 0 || encoded.len() == 10 {
            break;
        }
    }
    let value = Fields {
        data: &encoded,
        position: 0,
    }
    .vint()?;
    Ok((value, encoded))
}

/// RAR 5 header types.
mod kind5 {
    pub(super) const MAIN: u64 = 1;
    pub(super) const SERVICE: u64 = 3;
    pub(super) const ENCRYPTION: u64 = 4;
}

/// The comment of a RAR 5 archive: a `CMT` service header among those after the main header.
fn comment5(reader: &mut (impl Read + Seek)) -> Result<Option<Vec<u8>>, FormatError> {
    let mut first = true;
    loop {
        let expected_crc = u32::from_le_bytes(
            read_bytes(reader, 4)?
                .try_into()
                .map_err(|_| invalid("archive cut short"))?,
        );
        let (size, size_bytes) = read_vint(reader)?;
        if size > MAX_HEADER {
            return Err(invalid("header too large"));
        }
        let body = read_bytes(reader, size)?;
        let mut crc = Crc::new();
        crc.update(&size_bytes);
        crc.update(&body);
        if crc.sum() != expected_crc {
            return Err(invalid("damaged header"));
        }
        let mut fields = Fields {
            data: &body,
            position: 0,
        };
        let kind = fields.vint()?;
        let flags = fields.vint()?;
        if flags & 0x0001 != 0 {
            fields.vint()?;
        }
        let data_size = if flags & 0x0002 != 0 {
            fields.vint()?
        } else {
            0
        };
        match kind {
            kind5::ENCRYPTION => {
                return Err(FormatError::Encrypted {
                    reason: "the RAR archive's headers are encrypted",
                });
            }
            kind5::MAIN if first => {}
            kind5::SERVICE if !first => {
                if let Some(comment) = service5(&mut fields, reader, data_size)? {
                    return Ok(Some(comment));
                }
            }
            _ if first => return Err(invalid("no main archive header")),
            // The first file (or the end) ends the headers unrar looks at.
            _ => return Ok(None),
        }
        first = false;
        let skip = i64::try_from(data_size).map_err(|_| invalid("data too large"))?;
        reader.seek(SeekFrom::Current(skip))?;
    }
}

/// The comment in a RAR 5 service header, if it is the `CMT` one; the reader is left after its
/// data in that case.
fn service5(
    fields: &mut Fields<'_>,
    reader: &mut impl Read,
    data_size: u64,
) -> Result<Option<Vec<u8>>, FormatError> {
    let file_flags = fields.vint()?;
    fields.vint()?; // unpacked size
    fields.vint()?; // attributes
    if file_flags & 0x0002 != 0 {
        fields.u32()?; // modification time
    }
    let data_crc = if file_flags & 0x0004 != 0 {
        Some(fields.u32()?)
    } else {
        None
    };
    let compression = fields.vint()?;
    fields.vint()?; // host OS
    let name_length = fields.vint()?;
    if fields.bytes(name_length)? != b"CMT" {
        return Ok(None);
    }
    if (compression >> 7) & 0x07 != 0 {
        return Err(unsupported("compressed RAR comments cannot be read"));
    }
    if data_size > MAX_COMMENT {
        return Err(invalid("comment too large"));
    }
    let data = read_bytes(reader, data_size)?;
    if data_crc.is_some_and(|expected| crc32(&data) != expected) {
        return Err(invalid("damaged comment"));
    }
    Ok(Some(data))
}

/// RAR 4 block types and flags.
mod block4 {
    pub(super) const MAIN: u8 = 0x73;
    pub(super) const SERVICE: u8 = 0x7a;
    /// Main header: an old-style comment follows inside it.
    pub(super) const MAIN_COMMENT: u16 = 0x0002;
    /// Main header: the headers are encrypted.
    pub(super) const MAIN_PASSWORD: u16 = 0x0080;
    /// Block: a 32-bit data size follows the base header.
    pub(super) const LONG_BLOCK: u16 = 0x8000;
    /// Service header: 64-bit sizes.
    pub(super) const LARGE: u16 = 0x0100;
    /// Comment service header: the text is UTF-16.
    pub(super) const UNICODE_COMMENT: u32 = 0x01;
    /// Stored (uncompressed) data.
    pub(super) const STORE: u8 = 0x30;
}

/// The base of a RAR 4 block: type, flags, header size, and the whole header.
struct Block4 {
    kind: u8,
    flags: u16,
    header: Vec<u8>,
}

/// The block at the reader's position.
fn block4(reader: &mut impl Read) -> Result<Block4, FormatError> {
    let base = read_bytes(reader, 7)?;
    let size = u16::from_le_bytes([base[5], base[6]]);
    if size < 7 {
        return Err(invalid("damaged header"));
    }
    let mut header = base.clone();
    header.extend(read_bytes(reader, u64::from(size) - 7)?);
    Ok(Block4 {
        kind: base[2],
        flags: u16::from_le_bytes([base[3], base[4]]),
        header,
    })
}

/// A little-endian integer of `N` bytes at `offset` in a RAR 4 header.
fn le<const N: usize>(header: &[u8], offset: usize) -> Result<u64, FormatError> {
    let bytes = header
        .get(offset..offset + N)
        .ok_or_else(|| invalid("header cut short"))?;
    Ok(bytes
        .iter()
        .rev()
        .fold(0, |value, &byte| (value << 8) | u64::from(byte)))
}

/// The comment of a RAR 4 archive: a `CMT` service block among those after the main header.
fn comment4(reader: &mut (impl Read + Seek)) -> Result<Option<Vec<u8>>, FormatError> {
    reader.seek(SeekFrom::Start(SIGNATURE4.len() as u64))?;
    let main = block4(reader)?;
    if main.kind != block4::MAIN {
        return Err(invalid("no main archive header"));
    }
    if main.flags & block4::MAIN_PASSWORD != 0 {
        return Err(FormatError::Encrypted {
            reason: "the RAR archive's headers are encrypted",
        });
    }
    if main.flags & block4::MAIN_COMMENT != 0 {
        // RAR 2.x kept the comment inside the main header; Calibre's unrar does not report it.
        return Ok(None);
    }
    loop {
        // An archive with no files may simply end.
        let Ok(block) = block4(reader) else {
            return Ok(None);
        };
        if block.kind != block4::SERVICE {
            return Ok(None);
        }
        let header = &block.header;
        let mut packed = le::<4>(header, 7)?;
        if block.flags & block4::LARGE != 0 {
            packed |= le::<4>(header, 32)? << 32;
        }
        let name_offset = if block.flags & block4::LARGE != 0 {
            40
        } else {
            32
        };
        let name_length = usize::try_from(le::<2>(header, 26)?).unwrap_or(0);
        let name = header
            .get(name_offset..name_offset + name_length)
            .ok_or_else(|| invalid("header cut short"))?;
        if name != b"CMT" {
            let skip = if block.flags & block4::LONG_BLOCK != 0 {
                packed
            } else {
                0
            };
            let skip = i64::try_from(skip).map_err(|_| invalid("data too large"))?;
            reader.seek(SeekFrom::Current(skip))?;
            continue;
        }
        if header.get(25) != Some(&block4::STORE) {
            return Err(unsupported("compressed RAR comments cannot be read"));
        }
        if packed > MAX_COMMENT {
            return Err(invalid("comment too large"));
        }
        let data = read_bytes(reader, packed)?;
        if crc32(&data) != u32::try_from(le::<4>(header, 16)?).unwrap_or(0) {
            return Err(invalid("damaged comment"));
        }
        // The sub-flags of a service header sit where a file's attributes would.
        let sub_flags = u32::try_from(le::<4>(header, 28)?).unwrap_or(0);
        return Ok(Some(if sub_flags & block4::UNICODE_COMMENT != 0 {
            utf16_to_utf8(&data)
        } else {
            data
        }));
    }
}

/// UTF-16LE text as UTF-8, stopping at a terminating zero.
fn utf16_to_utf8(data: &[u8]) -> Vec<u8> {
    let units = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .take_while(|&unit| unit != 0);
    char::decode_utf16(units)
        .map(|character| character.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect::<String>()
        .into_bytes()
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    use crate::comic::tests::rar_builder::{RarSpec, build_rar4, build_rar5};

    fn read(data: Vec<u8>) -> Result<Option<Vec<u8>>, FormatError> {
        comment(&mut Cursor::new(data))
    }

    #[test]
    fn stored_comments_are_found() -> Result<(), FormatError> {
        let spec = RarSpec {
            comment: Some(b"{\"x\": 1}".to_vec()),
            ..RarSpec::default()
        };
        assert_eq!(read(build_rar5(&spec))?, spec.comment);
        assert_eq!(read(build_rar4(&spec))?, spec.comment);
        let plain = RarSpec::default();
        assert_eq!(read(build_rar5(&plain))?, None);
        assert_eq!(read(build_rar4(&plain))?, None);
        Ok(())
    }

    #[test]
    fn unicode_comments_are_found_and_old_ones_ignored() -> Result<(), FormatError> {
        let unicode = RarSpec {
            comment: Some("caf\u{e9}".as_bytes().to_vec()),
            unicode: true,
            ..RarSpec::default()
        };
        assert_eq!(read(build_rar4(&unicode))?, unicode.comment);
        let old = RarSpec {
            comment: Some(b"old".to_vec()),
            old_style: true,
            ..RarSpec::default()
        };
        assert_eq!(read(build_rar4(&old))?, None);
        Ok(())
    }

    #[test]
    fn compressed_and_damaged_comments_are_reported() {
        let compressed = RarSpec {
            comment: Some(b"x".to_vec()),
            compressed: true,
            ..RarSpec::default()
        };
        assert!(matches!(
            read(build_rar5(&compressed)),
            Err(FormatError::Unsupported { .. })
        ));
        assert!(matches!(
            read(build_rar4(&compressed)),
            Err(FormatError::Unsupported { .. })
        ));
        let mut damaged = build_rar5(&RarSpec {
            comment: Some(b"text".to_vec()),
            ..RarSpec::default()
        });
        let at = damaged.len() / 2;
        damaged[at] ^= 0xff;
        assert!(read(damaged).is_err());
        assert!(matches!(
            read(b"not a rar file".to_vec()),
            Err(FormatError::Invalid { .. })
        ));
    }
}
