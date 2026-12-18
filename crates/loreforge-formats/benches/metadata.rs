//! Benchmarks for EPUB metadata.
//!
//! Measures reading and writing the metadata of a package document typical of a Calibre-made
//! EPUB 3 (every field set, plus a 300-item manifest), and rewriting the metadata of a 20 MB
//! EPUB, which copies every other entry without recompressing it.
//!
//! Run with `cargo bench -p loreforge-formats --bench metadata`.

use std::fmt::Write as _;
use std::hint::black_box;
use std::io::Write as _;
use std::path::Path;

use criterion::{Criterion, criterion_group, criterion_main};
use jiff::Timestamp;
use loreforge_formats::opf::{ReadContext, read_metadata, write_metadata};
use loreforge_formats::{BookMetadata, epub};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// Chapters in the benchmark EPUB and the size of each.
const CHAPTER_COUNT: usize = 300;
const CHAPTER_BYTES: usize = 70_000;

/// A package document with every metadata field and a manifest of `CHAPTER_COUNT` chapters.
fn package() -> String {
    let mut manifest = String::new();
    let mut spine = String::new();
    for chapter in 0..CHAPTER_COUNT {
        // `write!` into a `String` cannot fail; `let _ =` discards the `fmt::Result`.
        let _ = write!(
            manifest,
            r#"<item id="c{chapter}" href="c{chapter}.xhtml" media-type="application/xhtml+xml"/>"#
        );
        let _ = write!(spine, r#"<itemref idref="c{chapter}"/>"#);
    }
    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid" prefix="calibre: https://calibre-ebook.com">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:11111111-2222-3333-4444-555555555555</dc:identifier>
    <dc:identifier>urn:isbn:9780441013593</dc:identifier>
    <dc:title id="t">Dune</dc:title>
    <meta refines="#t" property="file-as">Dune</meta>
    <dc:creator id="a1">Frank Herbert</dc:creator>
    <meta refines="#a1" property="role" scheme="marc:relators">aut</meta>
    <meta refines="#a1" property="file-as">Herbert, Frank</meta>
    <dc:language>en</dc:language>
    <dc:publisher>Ace</dc:publisher>
    <dc:date>1965-08-01T00:00:00+00:00</dc:date>
    <dc:subject>Science Fiction</dc:subject>
    <dc:subject>Classic</dc:subject>
    <dc:description>&lt;p&gt;A desert planet and its spice.&lt;/p&gt;</dc:description>
    <meta property="belongs-to-collection" id="s">Dune</meta>
    <meta refines="#s" property="collection-type">series</meta>
    <meta refines="#s" property="group-position">1</meta>
    <meta property="calibre:rating">8</meta>
    <meta property="dcterms:modified">2026-01-01T00:00:00Z</meta>
  </metadata>
  <manifest>{manifest}</manifest>
  <spine>{spine}</spine>
</package>"##
    )
}

/// Write an EPUB at `path` holding `opf` and `CHAPTER_COUNT` stored chapters.
fn build_epub(path: &Path, opf: &str) {
    let mut writer = ZipWriter::new(std::fs::File::create(path).expect("create EPUB"));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer.start_file("mimetype", stored).expect("entry");
    writer.write_all(b"application/epub+zip").expect("write");
    writer
        .start_file("META-INF/container.xml", SimpleFileOptions::default())
        .expect("entry");
    writer
        .write_all(
            br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        )
        .expect("write");
    writer
        .start_file("content.opf", SimpleFileOptions::default())
        .expect("entry");
    writer.write_all(opf.as_bytes()).expect("write");
    // Stored, so the archive really is about CHAPTER_COUNT * CHAPTER_BYTES on disk.
    let chapter = vec![b'x'; CHAPTER_BYTES];
    for number in 0..CHAPTER_COUNT {
        writer
            .start_file(format!("c{number}.xhtml"), stored)
            .expect("entry");
        writer.write_all(&chapter).expect("write");
    }
    writer.finish().expect("finish EPUB");
}

fn opf_benchmarks(criterion: &mut Criterion) {
    let opf = package();
    let context = ReadContext::now();
    let metadata: BookMetadata = read_metadata(&opf, &context).expect("valid package");
    let now = Timestamp::now();

    criterion.bench_function("opf_read_metadata", |bench| {
        bench.iter(|| read_metadata(black_box(&opf), &context));
    });
    criterion.bench_function("opf_write_metadata", |bench| {
        bench.iter(|| write_metadata(black_box(&opf), &metadata, now));
    });

    let folder = tempfile::tempdir().expect("temp dir");
    let path = folder.path().join("book.epub");
    build_epub(&path, &opf);
    criterion.bench_function("epub_read_metadata_20mb", |bench| {
        bench.iter(|| epub::read_metadata(black_box(&path)));
    });
    criterion.bench_function("epub_write_metadata_20mb", |bench| {
        bench.iter(|| epub::write_metadata(black_box(&path), &metadata));
    });
}

criterion_group!(benches, opf_benchmarks);
criterion_main!(benches);
