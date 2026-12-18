//! The ZIP archive comment, which lives in the end-of-central-directory record at the very end
//! of the file, so it can be read and replaced without touching the rest of the archive.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use memchr::memmem;

use crate::FormatError;

/// Signature of the end-of-central-directory record.
const END_SIGNATURE: &[u8; 4] = b"PK\x05\x06";
/// Size of that record without its comment.
const END_SIZE: u64 = 22;
/// Signature of the ZIP64 end-of-central-directory locator, just before the record.
const ZIP64_LOCATOR: &[u8; 4] = b"PK\x06\x07";
/// Signature of the ZIP64 end-of-central-directory record.
const ZIP64_END: &[u8; 4] = b"PK\x06\x06";
/// Signature of a central directory entry.
const CENTRAL_ENTRY: &[u8; 4] = b"PK\x01\x02";
/// Longest comment a ZIP file can hold.
const MAX_COMMENT: u64 = 0xffff;

/// The end-of-central-directory record of an archive.
#[derive(Debug)]
pub(crate) struct EndRecord {
    /// Where the record starts.
    pub(crate) offset: u64,
    /// The archive comment.
    pub(crate) comment: Vec<u8>,
}

fn invalid(reason: &'static str) -> FormatError {
    FormatError::Invalid {
        format: "CBZ",
        reason,
    }
}

fn u16_at(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([data[offset], data[offset + 1]])
}

fn u32_at(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn u64_at(data: &[u8], offset: usize) -> u64 {
    // The slice is exactly eight bytes, so the conversion cannot fail.
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap_or_default())
}

/// `length` bytes of `file` at `offset`.
fn read_at(file: &mut File, offset: u64, length: usize) -> Result<Vec<u8>, FormatError> {
    let mut data = vec![0; length];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut data)
        .map_err(|_| invalid("archive cut short"))?;
    Ok(data)
}

/// Find the end record as Python's `zipfile` does (which Calibre uses): at the very end if the
/// comment is empty, else the last record signature in the final 64 KiB, and check that a
/// central directory precedes it.
///
/// # Errors
///
/// [`FormatError::Invalid`] if the file is not a ZIP archive, [`FormatError::Io`] if it
/// cannot be read.
pub(crate) fn end_record(file: &mut File) -> Result<EndRecord, FormatError> {
    let length = file.metadata()?.len();
    if length < END_SIZE {
        return Err(invalid("too short for a ZIP archive"));
    }
    let tail_start = length.saturating_sub(MAX_COMMENT + END_SIZE);
    // At most 64 KiB + 22 bytes, so the length fits in `usize`.
    let tail = read_at(
        file,
        tail_start,
        usize::try_from(length - tail_start).unwrap_or(0),
    )?;
    let start = if tail.ends_with(&[0, 0]) && tail[tail.len() - 22..].starts_with(END_SIGNATURE) {
        tail.len() - 22
    } else {
        memmem::rfind(&tail, END_SIGNATURE).ok_or_else(|| invalid("no end of central directory"))?
    };
    let record = tail
        .get(start..start + 22)
        .ok_or_else(|| invalid("end of central directory cut short"))?;
    let comment_length = usize::from(u16_at(record, 20));
    let comment_end = (start + 22 + comment_length).min(tail.len());
    let end = EndRecord {
        offset: tail_start + start as u64,
        comment: tail[start + 22..comment_end].to_vec(),
    };
    check_central_directory(file, &end, record)?;
    Ok(end)
}

/// Check that the record's central directory starts with an entry, as opening the archive
/// would.
fn check_central_directory(
    file: &mut File,
    end: &EndRecord,
    record: &[u8],
) -> Result<(), FormatError> {
    let entries = u16_at(record, 10);
    let mut size = u64::from(u32_at(record, 12));
    let mut directory_end = end.offset;
    let zip64 = entries == u16::MAX || size == u64::from(u32::MAX);
    if zip64 && end.offset >= 20 {
        let locator = read_at(file, end.offset - 20, 20)?;
        if locator.starts_with(ZIP64_LOCATOR) {
            let record64_offset = u64_at(&locator, 8);
            let record64 = read_at(file, record64_offset, 56)?;
            if !record64.starts_with(ZIP64_END) {
                return Err(invalid("damaged ZIP64 end of central directory"));
            }
            size = u64_at(&record64, 40);
            directory_end = record64_offset;
        }
    }
    if size == 0 {
        return Ok(());
    }
    let start = directory_end
        .checked_sub(size)
        .ok_or_else(|| invalid("central directory out of range"))?;
    if read_at(file, start, 4)? != CENTRAL_ENTRY {
        return Err(invalid("no central directory"));
    }
    Ok(())
}

/// The comment of the ZIP archive in `file`.
///
/// # Errors
///
/// As [`end_record`].
pub(crate) fn comment(file: &mut File) -> Result<Vec<u8>, FormatError> {
    Ok(end_record(file)?.comment)
}

/// Replace the comment of the ZIP archive at `path`, in place: only the end of the file
/// changes. If writing fails, the original end is put back.
///
/// # Errors
///
/// As [`end_record`], plus [`FormatError::Invalid`] if `comment` is longer than a ZIP comment
/// can be and [`FormatError::Io`] if the file cannot be written.
pub(crate) fn replace_comment(path: &Path, comment: &[u8]) -> Result<(), FormatError> {
    let comment_length =
        u16::try_from(comment.len()).map_err(|_| invalid("metadata too long for a ZIP comment"))?;
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let end = end_record(&mut file)?;
    let length = file.metadata()?.len();
    // The comment length field, the comment and anything after it.
    let field = end.offset + 20;
    let mut original = Vec::new();
    file.seek(SeekFrom::Start(field))?;
    file.read_to_end(&mut original)?;

    let mut replace = |tail: &[u8], total: u64| -> std::io::Result<()> {
        file.seek(SeekFrom::Start(field))?;
        file.write_all(tail)?;
        file.set_len(total)?;
        file.sync_all()
    };
    let mut tail = Vec::with_capacity(2 + comment.len());
    tail.extend_from_slice(&comment_length.to_le_bytes());
    tail.extend_from_slice(comment);
    let written = replace(&tail, field + tail.len() as u64);
    if let Err(error) = written {
        // Best effort: put the original end back.
        let _ = replace(&original, length);
        return Err(FormatError::Io(error));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    fn archive(comment: &[u8]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("001.jpg", SimpleFileOptions::default())
            .expect("entry");
        writer.write_all(b"image").expect("data");
        writer
            .set_raw_comment(comment.to_vec().into_boxed_slice())
            .expect("short comment");
        writer.finish().expect("archive").into_inner()
    }

    #[test]
    fn comments_are_read_and_replaced() -> Result<(), FormatError> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("book.cbz");
        std::fs::write(&path, archive(b"old comment"))?;
        assert_eq!(comment(&mut File::open(&path)?)?, b"old comment");

        for new in [&b"a much longer comment than before"[..], b"", b"short"] {
            replace_comment(&path, new)?;

            assert_eq!(comment(&mut File::open(&path)?)?, new);
            let archive = zip::ZipArchive::new(File::open(&path)?)?;
            assert_eq!(archive.comment(), new);
            assert_eq!(archive.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn non_archives_are_rejected() -> Result<(), FormatError> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("book.cbz");
        std::fs::write(&path, b"PK but not really a ZIP archive at all")?;
        assert!(matches!(
            comment(&mut File::open(&path)?),
            Err(FormatError::Invalid { .. })
        ));
        let mut fake = b"PK\x05\x06".to_vec();
        fake.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        std::fs::write(&path, &fake)?;
        assert!(matches!(
            comment(&mut File::open(&path)?),
            Err(FormatError::Invalid { .. })
        ));
        assert!(replace_comment(&path, &vec![b'x'; 70_000]).is_err());
        Ok(())
    }
}
