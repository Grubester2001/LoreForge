//! Writing metadata into a PDF as an incremental update: new revisions of the information
//! dictionary, the XMP stream and (when needed) the catalog are appended to the file, which
//! leaves every original byte in place.

use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write as _};
use std::path::Path;

use jiff::Timestamp;

use super::crypt::Crypt;
use super::file::{Entry, PdfFile};
use super::object::{Dictionary, Object, ObjectId};
use super::{text, xmp};
use crate::{BookMetadata, FormatError};

fn invalid(reason: &'static str) -> FormatError {
    FormatError::Invalid {
        format: "PDF",
        reason,
    }
}

/// Write `metadata` into the PDF at `path`, stamped with `now`.
pub(super) fn write(
    path: &Path,
    metadata: &BookMetadata,
    now: Timestamp,
) -> Result<(), FormatError> {
    // The file is read, then closed, before it is opened for writing (Windows will not let a
    // file be opened twice this way).
    let (original_length, bytes) = {
        let mut pdf = PdfFile::open(path)?;
        let bytes = build_update(&mut pdf, metadata, now)?;
        (pdf.length(), bytes)
    };
    append(path, original_length, &bytes)
}

/// Append `bytes` to the file, which must still be `original_length` long. A failed write is
/// cut off again so the file stays as it was.
fn append(path: &Path, original_length: u64, bytes: &[u8]) -> Result<(), FormatError> {
    let mut file = OpenOptions::new().write(true).open(path)?;
    if file.metadata()?.len() != original_length {
        return Err(invalid("the file changed while it was being updated"));
    }
    file.seek(SeekFrom::End(0))?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    if let Err(error) = written {
        // Best effort: the original error is the one worth reporting.
        let _ = file.set_len(original_length);
        return Err(error.into());
    }
    Ok(())
}

/// The bytes of the incremental update.
fn build_update(
    pdf: &mut PdfFile,
    metadata: &BookMetadata,
    now: Timestamp,
) -> Result<Vec<u8>, FormatError> {
    let trailer = pdf.trailer().clone();
    let root = trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .ok_or(invalid("the catalog is not an indirect object"))?;
    let mut catalog = pdf
        .dictionary(&Object::Reference(root))?
        .ok_or(invalid("no document catalog"))?;
    let mut next_number = pdf.next_object_number();
    let mut allocate = || {
        let id = ObjectId {
            number: next_number,
            generation: 0,
        };
        next_number += 1;
        id
    };

    let metadata_id = catalog.get(b"Metadata").and_then(Object::as_reference);
    let existing_xmp = metadata_id
        .and_then(|id| pdf.stream(id).ok())
        .and_then(|stream| xmp::parse(&stream.data));
    let packet = xmp::write(existing_xmp.as_ref(), metadata, now);

    let (info_id, mut info) = match trailer.get(b"Info") {
        Some(Object::Reference(id)) => (
            *id,
            pdf.dictionary(&Object::Reference(*id))?.unwrap_or_default(),
        ),
        Some(Object::Dictionary(dictionary)) => (allocate(), dictionary.clone()),
        _ => (allocate(), Dictionary::default()),
    };
    update_info(&mut info, metadata, now);
    let crypt = pdf.crypt().cloned();

    let mut objects: Vec<(ObjectId, Vec<u8>)> = Vec::with_capacity(3);
    let metadata_id = if let Some(id) = metadata_id {
        id
    } else {
        let id = allocate();
        catalog.set(b"Metadata", Object::Reference(id));
        objects.push((
            root,
            indirect(root, &Object::Dictionary(catalog), crypt.as_ref()),
        ));
        id
    };
    objects.push((
        info_id,
        indirect(info_id, &Object::Dictionary(info), crypt.as_ref()),
    ));
    objects.push((
        metadata_id,
        metadata_stream(metadata_id, &packet, crypt.as_ref()),
    ));

    finish(pdf, objects, &trailer, info_id, next_number)
}

/// The appended bytes: `objects` (already serialized), then a cross-reference section for
/// them in the file's own style, and the trailer.
fn finish(
    pdf: &PdfFile,
    objects: Vec<(ObjectId, Vec<u8>)>,
    old_trailer: &Dictionary,
    info_id: ObjectId,
    next_number: u32,
) -> Result<Vec<u8>, FormatError> {
    // A line break first, in case the file does not end with one.
    let mut out = b"\n".to_vec();
    let base = pdf.length();
    let mut rows: Vec<Row> = Vec::with_capacity(objects.len() + 1);
    for (id, bytes) in objects {
        rows.push(Row {
            number: id.number,
            generation: id.generation,
            entry: Entry::Offset {
                offset: base + out.len() as u64,
            },
        });
        out.extend_from_slice(&bytes);
    }
    // A file whose cross-references had to be rebuilt gets a complete section, since there is
    // no valid earlier section to point back to.
    let complete = pdf.startxref().is_none();
    if complete {
        let written: Vec<u32> = rows.iter().map(|row| row.number).collect();
        rows.extend(
            pdf.entries()
                .into_iter()
                .filter(|(number, entry)| !written.contains(number) && *entry != Entry::Free)
                .map(|(number, entry)| Row {
                    number,
                    generation: 0,
                    entry,
                }),
        );
    }
    let mut new_trailer = Dictionary::default();
    for key in [&b"Root"[..], b"Encrypt", b"ID"] {
        if let Some(value) = old_trailer.get(key) {
            new_trailer.set(key, value.clone());
        }
    }
    new_trailer.set(b"Info", Object::Reference(info_id));
    if let Some(previous) = pdf.startxref() {
        new_trailer.set(
            b"Prev",
            Object::Integer(i64::try_from(previous).map_err(|_| invalid("file too large"))?),
        );
    }
    let needs_stream = rows
        .iter()
        .any(|row| matches!(row.entry, Entry::Compressed { .. }));
    let section = Section {
        base,
        rows,
        trailer: new_trailer,
    };
    if pdf.uses_xref_stream() || needs_stream {
        // The cross-reference stream takes the next free number.
        let stream_id = ObjectId {
            number: next_number,
            generation: 0,
        };
        section.write_stream(stream_id, next_number + 1, &mut out);
    } else {
        section.write_table(next_number, complete, &mut out);
    }
    Ok(out)
}

/// Set the information dictionary's title, author, keywords and modification date. The
/// subject is dropped when there are no tags, because Calibre would read it as one.
fn update_info(info: &mut Dictionary, metadata: &BookMetadata, now: Timestamp) {
    let mut set_text = |key: &[u8], value: Option<String>| match value {
        Some(value) => info.set(key, Object::String(text::encode(&value))),
        None => info.remove(key),
    };
    set_text(b"Title", metadata.title.clone());
    set_text(
        b"Author",
        (!metadata.authors.is_empty()).then(|| metadata.authors.join(" & ")),
    );
    set_text(
        b"Keywords",
        (!metadata.tags.is_empty()).then(|| metadata.tags.join(", ")),
    );
    if metadata.tags.is_empty() {
        info.remove(b"Subject");
    }
    info.set(
        b"ModDate",
        Object::String(text::format_date(now).into_bytes()),
    );
}

/// `N G obj ... endobj` for a non-stream object, its strings encrypted when the file is.
fn indirect(id: ObjectId, object: &Object, crypt: Option<&Crypt>) -> Vec<u8> {
    let object = match crypt {
        Some(crypt) => encrypt_all(crypt, id, object.clone()),
        None => object.clone(),
    };
    let mut out = format!("{} {} obj\n", id.number, id.generation).into_bytes();
    object.write_to(&mut out);
    out.extend_from_slice(b"\nendobj\n");
    out
}

/// The XMP metadata stream object, uncompressed so other tools can find and read it.
fn metadata_stream(id: ObjectId, packet: &[u8], crypt: Option<&Crypt>) -> Vec<u8> {
    let data = match crypt {
        Some(crypt) if crypt.encrypts_metadata() => crypt.encrypt_stream(id, packet),
        _ => packet.to_vec(),
    };
    let mut dictionary = Dictionary::default();
    dictionary.set(b"Type", Object::Name(b"Metadata".to_vec()));
    dictionary.set(b"Subtype", Object::Name(b"XML".to_vec()));
    dictionary.set(
        b"Length",
        Object::Integer(i64::try_from(data.len()).unwrap_or(i64::MAX)),
    );
    let mut out = format!("{} {} obj\n", id.number, id.generation).into_bytes();
    dictionary.write_to(&mut out);
    out.extend_from_slice(b"\nstream\n");
    out.extend_from_slice(&data);
    out.extend_from_slice(b"\nendstream\nendobj\n");
    out
}

/// Encrypt every string inside `object` for object `id`.
fn encrypt_all(crypt: &Crypt, id: ObjectId, object: Object) -> Object {
    match object {
        Object::String(bytes) => Object::String(crypt.encrypt_string(id, &bytes)),
        Object::Array(items) => Object::Array(
            items
                .into_iter()
                .map(|item| encrypt_all(crypt, id, item))
                .collect(),
        ),
        Object::Dictionary(dictionary) => {
            let mut encrypted = Dictionary::default();
            for (key, value) in dictionary.iter() {
                encrypted.push(key.to_vec(), encrypt_all(crypt, id, value.clone()));
            }
            Object::Dictionary(encrypted)
        }
        other => other,
    }
}

/// One object in a cross-reference section.
#[derive(Debug, Clone, Copy)]
struct Row {
    number: u32,
    generation: u16,
    entry: Entry,
}

/// A cross-reference section about to be written.
struct Section {
    /// Where the appended bytes start in the file.
    base: u64,
    /// Every object the section lists.
    rows: Vec<Row>,
    /// The trailer entries (`Root`, `Info`, `Prev` and so on).
    trailer: Dictionary,
}

impl Section {
    /// A classic `xref` table, its trailer, and the closing `startxref`.
    fn write_table(mut self, size: u32, complete: bool, out: &mut Vec<u8>) {
        let start = self.base + out.len() as u64;
        out.extend_from_slice(b"xref\n");
        if complete {
            self.rows.push(Row {
                number: 0,
                generation: 0xFFFF,
                entry: Entry::Free,
            });
        }
        self.rows.sort_unstable_by_key(|row| row.number);
        for run in runs(&self.rows) {
            // `write!` into a `Vec<u8>` cannot fail, so its result is discarded with `let _`.
            let _ = writeln!(out, "{} {}", run[0].number, run.len());
            for row in run {
                // Every row is exactly 20 bytes, ending in CR LF.
                match row.entry {
                    Entry::Offset { offset } => {
                        let _ = write!(out, "{offset:010} {:05} n\r\n", row.generation);
                    }
                    Entry::Free | Entry::Compressed { .. } => {
                        out.extend_from_slice(b"0000000000 65535 f\r\n");
                    }
                }
            }
        }
        self.trailer.set(b"Size", Object::Integer(i64::from(size)));
        out.extend_from_slice(b"trailer\n");
        self.trailer.write_to(out);
        let _ = write!(out, "\nstartxref\n{start}\n%%EOF\n");
    }

    /// A cross-reference stream object (listing itself too), and the closing `startxref`.
    fn write_stream(mut self, id: ObjectId, next_number: u32, out: &mut Vec<u8>) {
        let start = self.base + out.len() as u64;
        self.rows.push(Row {
            number: id.number,
            generation: id.generation,
            entry: Entry::Offset { offset: start },
        });
        self.rows.sort_unstable_by_key(|row| row.number);
        let largest = self
            .rows
            .iter()
            .map(|row| match row.entry {
                Entry::Offset { offset } => offset,
                Entry::Compressed { stream, .. } => u64::from(stream),
                Entry::Free => 0,
            })
            .max()
            .unwrap_or(0);
        // Bytes needed for the largest offset: at least one.
        let width = usize::try_from(largest.bit_width().div_ceil(8))
            .unwrap_or(8)
            .max(1);
        let mut data = Vec::with_capacity(self.rows.len() * (width + 3));
        let mut index = Vec::new();
        for run in runs(&self.rows) {
            index.push(Object::Integer(i64::from(run[0].number)));
            index.push(Object::Integer(i64::try_from(run.len()).unwrap_or(0)));
            for row in run {
                let (kind, second, third) = match row.entry {
                    Entry::Free => (0_u8, 0, 0xFFFF),
                    Entry::Offset { offset } => (1, offset, row.generation),
                    Entry::Compressed { stream, index } => (
                        2,
                        u64::from(stream),
                        u16::try_from(index).unwrap_or(u16::MAX),
                    ),
                };
                data.push(kind);
                data.extend_from_slice(&second.to_be_bytes()[8 - width..]);
                data.extend_from_slice(&third.to_be_bytes());
            }
        }
        let width = i64::try_from(width).unwrap_or(8);
        let mut dictionary = self.trailer;
        dictionary.set(b"Type", Object::Name(b"XRef".to_vec()));
        dictionary.set(
            b"Size",
            Object::Integer(i64::from(next_number.max(id.number + 1))),
        );
        dictionary.set(b"Index", Object::Array(index));
        dictionary.set(
            b"W",
            Object::Array(vec![
                Object::Integer(1),
                Object::Integer(width),
                Object::Integer(2),
            ]),
        );
        dictionary.set(
            b"Length",
            Object::Integer(i64::try_from(data.len()).unwrap_or(i64::MAX)),
        );
        let _ = writeln!(out, "{} {} obj", id.number, id.generation);
        dictionary.write_to(out);
        out.extend_from_slice(b"\nstream\n");
        out.extend_from_slice(&data);
        let _ = write!(out, "\nendstream\nendobj\nstartxref\n{start}\n%%EOF\n");
    }
}

/// Split rows sorted by number into runs of consecutive numbers.
fn runs(rows: &[Row]) -> Vec<&[Row]> {
    let mut runs = Vec::new();
    let mut start = 0;
    for position in 1..=rows.len() {
        let breaks =
            position == rows.len() || rows[position].number != rows[position - 1].number + 1;
        if breaks {
            runs.push(&rows[start..position]);
            start = position;
        }
    }
    runs
}
