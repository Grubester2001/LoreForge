//! PDF reading and writing on small files built here: classic cross-reference tables,
//! cross-reference streams with object streams, and damaged offsets.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use jiff::tz::TimeZone;
use loreforge_core::library::model::Rating;

use super::*;
use crate::Series;

fn context() -> ReadContext {
    ReadContext::at(
        "2026-12-18T18:00:00Z".parse().expect("timestamp"),
        TimeZone::fixed(jiff::tz::offset(-6)),
    )
}

/// Objects 1 (catalog), 2 (pages), 3 (page) and 4 (information dictionary with `info`).
fn objects(info: &str) -> Vec<Vec<u8>> {
    vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>".to_vec(),
        format!("<< {info} >>").into_bytes(),
    ]
}

/// A PDF 1.4 file with a classic table; `shift` moves every recorded offset, to damage it.
fn classic(info: &str, shift: u64) -> Vec<u8> {
    let mut data = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in objects(info).iter().enumerate() {
        offsets.push(data.len() as u64 + shift);
        let _ = writeln!(data, "{} 0 obj", number + 1);
        data.extend_from_slice(body);
        data.extend_from_slice(b"\nendobj\n");
    }
    let xref = data.len();
    let _ = write!(data, "xref\n0 5\n0000000000 65535 f \n");
    for offset in offsets {
        let _ = writeln!(data, "{offset:010} 00000 n ");
    }
    let _ = write!(
        data,
        "trailer\n<< /Size 5 /Root 1 0 R /Info 4 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    );
    data
}

/// A PDF 1.5 file: catalog and information dictionary inside a compressed object stream,
/// listed by a compressed cross-reference stream with a PNG predictor.
fn compressed(info: &str) -> Vec<u8> {
    let bodies = objects(info);
    let mut data = b"%PDF-1.5\n".to_vec();
    // Object 3 (the page) is stored directly; 1, 2 and 4 go into object stream 5.
    let page_offset = data.len();
    data.extend_from_slice(b"3 0 obj\n");
    data.extend_from_slice(&bodies[2]);
    data.extend_from_slice(b"\nendobj\n");
    let mut header = String::new();
    let mut body = Vec::new();
    for (number, index) in [(1, 0), (2, 1), (4, 3)] {
        let _ = write!(header, "{number} {} ", body.len());
        body.extend_from_slice(&bodies[index]);
        body.push(b' ');
    }
    let contents = [header.as_bytes(), &body].concat();
    let packed = zlib(&contents);
    let stream_offset = data.len();
    let _ = write!(
        data,
        "5 0 obj\n<< /Type /ObjStm /N 3 /First {} /Filter /FlateDecode /Length {} >>\nstream\n",
        header.len(),
        packed.len()
    );
    data.extend_from_slice(&packed);
    data.extend_from_slice(b"\nendstream\nendobj\n");
    let xref_offset = data.len();
    // Rows: type (1 byte), field 2 (2 bytes), field 3 (1 byte), each PNG "Up"-filtered.
    let offset = |value: usize| {
        u16::try_from(value)
            .expect("test files stay small")
            .to_be_bytes()
    };
    let row = |kind: u8, [high, low]: [u8; 2], third: u8| [kind, high, low, third];
    let rows: [[u8; 4]; 7] = [
        row(0, [0, 0], 0),
        row(2, [0, 5], 0),
        row(2, [0, 5], 1),
        row(1, offset(page_offset), 0),
        row(2, [0, 5], 2),
        row(1, offset(stream_offset), 0),
        row(1, offset(xref_offset), 0),
    ];
    let mut filtered = Vec::new();
    let mut previous = [0_u8; 4];
    for row in rows {
        filtered.push(2);
        filtered.extend(
            row.iter()
                .zip(previous)
                .map(|(byte, up)| byte.wrapping_sub(up)),
        );
        previous = row;
    }
    let packed = zlib(&filtered);
    let _ = write!(
        data,
        "6 0 obj\n<< /Type /XRef /Size 7 /W [1 2 1] /Root 1 0 R /Info 4 0 R \
         /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 4 >> /Length {} >>\nstream\n",
        packed.len()
    );
    data.extend_from_slice(&packed);
    let _ = write!(
        data,
        "\nendstream\nendobj\nstartxref\n{xref_offset}\n%%EOF\n"
    );
    data
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).expect("in memory");
    encoder.finish().expect("in memory")
}

fn save(folder: &Path, name: &str, data: &[u8]) -> PathBuf {
    let path = folder.join(name);
    std::fs::write(&path, data).expect("write test PDF");
    path
}

fn full_metadata() -> BookMetadata {
    BookMetadata {
        title: Some("Dune: Part One \u{e9}".to_owned()),
        title_sort: Some("Dune Part One".to_owned()),
        authors: vec!["Frank Herbert".to_owned(), "Brian Herbert".to_owned()],
        author_sort: Some("Herbert, Frank & Herbert, Brian".to_owned()),
        tags: vec!["sf".to_owned(), "classic".to_owned()],
        series: Some(Series {
            name: "Dune".to_owned(),
            index: 1.5,
        }),
        publisher: Some("Ace".to_owned()),
        published: Some("1965-08-01T05:00:00Z".parse().expect("timestamp")),
        languages: vec!["eng".to_owned()],
        identifiers: BTreeMap::from([("isbn".to_owned(), "9780441013593".to_owned())]),
        comments: Some("<p>Spice & sand</p>".to_owned()),
        rating: Rating::from_half_stars(8),
    }
}

#[test]
fn information_dictionary_reads_like_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let path = save(
        folder.path(),
        "a.pdf",
        &classic(
            "/Title (Dune\\nsecond line) /Author (Frank Herbert and Kevin J. Anderson) \
             /Keywords (sf, 9780441013593, classic) /Subject (Desert planets)",
            0,
        ),
    );

    let metadata = read_metadata_with(&path, &context()).expect("readable");

    // Calibre shows a line break inside an information value as a question mark.
    assert_eq!(metadata.title.as_deref(), Some("Dune?second line"));
    assert_eq!(metadata.authors, ["Frank Herbert", "Kevin J. Anderson"]);
    assert_eq!(metadata.tags, ["Desert planets", "sf", "classic"]);
    assert_eq!(
        metadata.identifiers.get("isbn").map(String::as_str),
        Some("9780441013593")
    );
}

#[test]
fn compressed_cross_references_and_object_streams_read() {
    let folder = tempfile::tempdir().expect("temp dir");
    let path = save(
        folder.path(),
        "b.pdf",
        &compressed("/Title <FEFF0044007500F1006500> /Author (Frank Herbert)"),
    );

    let metadata = read_metadata_with(&path, &context()).expect("readable");

    assert_eq!(metadata.title.as_deref(), Some("Du\u{f1}e"));
    assert_eq!(metadata.authors, ["Frank Herbert"]);
}

#[test]
fn damaged_offsets_are_found_by_scanning() {
    let folder = tempfile::tempdir().expect("temp dir");
    let path = save(folder.path(), "c.pdf", &classic("/Title (Found)", 7));

    let metadata = read_metadata_with(&path, &context()).expect("readable");

    assert_eq!(metadata.title.as_deref(), Some("Found"));
}

#[test]
fn writes_append_and_read_back() {
    let folder = tempfile::tempdir().expect("temp dir");
    for (name, original) in [
        (
            "classic.pdf",
            classic("/Title (Old) /Producer (Keep Me) /Subject (Old subject)", 0),
        ),
        (
            "compressed.pdf",
            compressed("/Title (Old) /Producer (Keep Me)"),
        ),
        (
            "damaged.pdf",
            classic("/Title (Old) /Producer (Keep Me)", 7),
        ),
    ] {
        let path = save(folder.path(), name, &original);
        let metadata = full_metadata();

        write_metadata(&path, &metadata).expect("writable");

        let written = std::fs::read(&path).expect("read back");
        assert!(
            written.starts_with(&original),
            "{name}: original bytes kept"
        );
        assert_eq!(
            read_metadata_with(&path, &context()).expect("readable"),
            metadata,
            "{name}"
        );

        // A second update chains onto the first.
        let cleared = BookMetadata {
            title: Some("Second".to_owned()),
            ..BookMetadata::default()
        };
        write_metadata(&path, &cleared).expect("writable twice");
        assert_eq!(
            read_metadata_with(&path, &context()).expect("readable"),
            cleared,
            "{name}"
        );
    }
}

#[test]
fn files_that_are_not_pdfs_are_rejected() {
    let folder = tempfile::tempdir().expect("temp dir");
    let path = save(folder.path(), "d.pdf", b"not a pdf at all");

    assert!(matches!(
        read_metadata(&path),
        Err(FormatError::Invalid { format: "PDF", .. })
    ));
}
