//! Building small RAR archives (stored files and comments only) for tests. Shared by the
//! Calibre comparison tests and the unit tests in `src/comic`, which include this file with
//! `#[path]`.
// Test archives are tiny, so lengths always fit the header fields they are cast to.
#![allow(clippy::cast_possible_truncation)]

use flate2::Crc;

/// What to put in a test RAR archive.
#[derive(Debug, Clone)]
pub struct RarSpec {
    /// The archive comment (UTF-8), if any.
    pub comment: Option<Vec<u8>>,
    /// RAR 4: store the comment as UTF-16.
    pub unicode: bool,
    /// RAR 4: an old-style comment inside the main header.
    pub old_style: bool,
    /// Mark the comment as compressed (its bytes stay as they are).
    pub compressed: bool,
    /// Stored files: name and content.
    pub files: Vec<(String, Vec<u8>)>,
}

impl Default for RarSpec {
    fn default() -> Self {
        Self {
            comment: None,
            unicode: false,
            old_style: false,
            compressed: false,
            // The smallest JPEG Calibre's cover extraction accepts as a file.
            files: vec![("001.jpg".to_owned(), b"\xff\xd8\xff\xd9".to_vec())],
        }
    }
}

fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = Crc::new();
    for part in parts {
        crc.update(part);
    }
    crc.sum()
}

/// RAR 5's variable-length integer.
fn vint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// A RAR 5 header of `kind` with `fields`, and `data` after it.
fn header5(kind: u64, fields: &[u8], data: &[u8]) -> Vec<u8> {
    let flags = if data.is_empty() { 0 } else { 0x0002 };
    let mut body = vint(kind);
    body.extend(vint(flags));
    if !data.is_empty() {
        body.extend(vint(data.len() as u64));
    }
    body.extend_from_slice(fields);
    let size = vint(body.len() as u64);
    let mut out = crc32(&[&size, &body]).to_le_bytes().to_vec();
    out.extend(size);
    out.extend(body);
    out.extend_from_slice(data);
    out
}

/// The fields of a RAR 5 file or service header for stored `data` named `name`.
fn file_fields5(name: &str, data: &[u8], compressed: bool) -> Vec<u8> {
    let mut fields = vint(0x0004);
    fields.extend(vint(data.len() as u64));
    fields.extend(vint(0x20));
    fields.extend(crc32(&[data]).to_le_bytes());
    fields.extend(vint(if compressed { 3 << 7 } else { 0 }));
    fields.extend(vint(0));
    fields.extend(vint(name.len() as u64));
    fields.extend_from_slice(name.as_bytes());
    fields
}

/// A RAR 5 archive as `spec` describes.
pub fn build_rar5(spec: &RarSpec) -> Vec<u8> {
    let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
    out.extend(header5(1, &vint(0), &[]));
    if let Some(comment) = &spec.comment {
        out.extend(header5(
            3,
            &file_fields5("CMT", comment, spec.compressed),
            comment,
        ));
    }
    for (name, data) in &spec.files {
        out.extend(header5(2, &file_fields5(name, data, false), data));
    }
    out.extend(header5(5, &vint(0), &[]));
    out
}

/// A RAR 4 block: `kind`, `flags`, `fields` after the base header, then `data`.
fn block4(kind: u8, flags: u16, fields: &[u8], data: &[u8]) -> Vec<u8> {
    let size = (7 + fields.len()) as u16;
    let mut header = vec![0, 0, kind];
    header.extend(flags.to_le_bytes());
    header.extend(size.to_le_bytes());
    header.extend_from_slice(fields);
    let crc = (crc32(&[&header[2..]]) & 0xffff) as u16;
    header[..2].copy_from_slice(&crc.to_le_bytes());
    header.extend_from_slice(data);
    header
}

/// A RAR 4 file (0x74) or service (0x7a) block for stored `data`.
fn file_block4(kind: u8, name: &str, data: &[u8], attributes: u32, method: u8) -> Vec<u8> {
    let mut fields = (data.len() as u32).to_le_bytes().to_vec();
    fields.extend((data.len() as u32).to_le_bytes());
    fields.push(2);
    fields.extend(crc32(&[data]).to_le_bytes());
    fields.extend(0_u32.to_le_bytes());
    fields.push(29);
    fields.push(method);
    fields.extend((name.len() as u16).to_le_bytes());
    fields.extend(attributes.to_le_bytes());
    fields.extend_from_slice(name.as_bytes());
    block4(kind, 0x8000, &fields, data)
}

/// A RAR 4 archive as `spec` describes.
pub fn build_rar4(spec: &RarSpec) -> Vec<u8> {
    let method = if spec.compressed { 0x33 } else { 0x30 };
    let mut out = b"Rar!\x1a\x07\x00".to_vec();
    let mut main_fields = vec![0; 6];
    let old_comment = spec.comment.as_ref().filter(|_| spec.old_style);
    if let Some(comment) = old_comment {
        let mut fields = (comment.len() as u16).to_le_bytes().to_vec();
        fields.push(29);
        fields.push(method);
        fields.extend(((crc32(&[comment]) & 0xffff) as u16).to_le_bytes());
        let mut block = vec![0, 0, 0x75, 0, 0];
        block.extend(((13 + comment.len()) as u16).to_le_bytes());
        block.extend(fields);
        block.extend_from_slice(comment);
        let crc = (crc32(&[&block[2..]]) & 0xffff) as u16;
        block[..2].copy_from_slice(&crc.to_le_bytes());
        main_fields.extend(block);
    }
    out.extend(block4(
        0x73,
        if old_comment.is_some() { 0x0002 } else { 0 },
        &main_fields,
        &[],
    ));
    if let Some(comment) = spec.comment.as_ref().filter(|_| !spec.old_style) {
        let (data, flags) = if spec.unicode {
            let text = String::from_utf8_lossy(comment);
            let data: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            (data, 1)
        } else {
            (comment.clone(), 0)
        };
        out.extend(file_block4(0x7a, "CMT", &data, flags, method));
    }
    for (name, data) in &spec.files {
        out.extend(file_block4(0x74, name, data, 0x20, 0x30));
    }
    out.extend(block4(0x7b, 0x4000, &[], &[]));
    out
}
