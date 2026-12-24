//! Benchmarks for EPUB, PDF, MOBI, comic (CBZ), FB2, DOCX, TXT, HTML and TXTZ metadata.
//!
//! Measures reading and writing the metadata of a package document typical of a Calibre-made
//! EPUB 3 (every field set, plus a 300-item manifest), and rewriting the metadata of a 20 MB
//! EPUB, which copies every other entry without recompressing it; reading that EPUB into a
//! publication for conversion, and writing the publication as an EPUB again. For PDF: reading and
//! writing (an appended update) the metadata of a 20 MB file with 2,000 pages. For MOBI:
//! reading and rewriting the metadata of a 20 MB joint MOBI/KF8 book with 5,000 text records.
//! For CBZ: reading and replacing the `ComicBookInfo` comment of a 20 MB archive of 400 pages.
//! For FB2: reading and rewriting the description of a 20 MB book with 2,000 sections. For
//! DOCX: reading and rewriting the properties of a 20 MB document with 200 images. For TXT and
//! HTML: reading the header of a 20 MB book (Calibre reads only its start), and turning the
//! 20 MB TXT book into a publication of XHTML pages for conversion. For TXTZ: reading
//! and rewriting the package document of an archive holding 20 MB of text. Cover benchmarks
//! read a 600 by 800 JPEG cover from the 20 MB EPUB, MOBI, FB2 (base64), CBZ and DOCX files,
//! draw a 600 by 800 cover, draw the styled title page of an EPUB without a cover image (with
//! the `render` feature), and make thumbnails of 64 covers of 1200 by 1800 (and check that 64
//! thumbnails are current). The import benchmark reads 100 books to add, each an EPUB with a
//! cover and a TXT file.
//!
//! Run with `cargo bench -p loreforge-formats --bench metadata`.

use std::fmt::Write as _;
use std::hint::black_box;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use jiff::Timestamp;
use loreforge_core::library::ids::BookId;
use loreforge_core::library::import::FileNamePattern;
use loreforge_formats::ReadContext;
use loreforge_formats::cover::generate::CoverDesign;
use loreforge_formats::opf::{read_metadata, write_metadata};
use loreforge_formats::paged::PagedBook as _;
use loreforge_formats::thumbnail::ThumbnailCache;
use loreforge_formats::{BookMetadata, comic, docx, epub, extz, fb2, html, import, mobi, pdf, txt};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

// The MOBI builder shared with the tests.
#[path = "../tests/common/mobi.rs"]
mod mobi_builder;
// The PDF builder shared with the tests.
#[path = "../tests/common/pdf.rs"]
mod pdf_builder;
// The RAR builder shared with the tests; the benchmarks use only part of it.
#[allow(dead_code)]
#[path = "../tests/common/rar.rs"]
mod rar_builder;

/// Chapters in the benchmark EPUB and the size of each.
const CHAPTER_COUNT: usize = 300;
const CHAPTER_BYTES: usize = 70_000;

/// A 600 by 800 JPEG with a gradient, about the size of a real cover.
fn jpeg(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        // The lowest byte of each value: a repeating gradient.
        image::Rgb([
            x.to_le_bytes()[0],
            y.to_le_bytes()[0],
            (x + y).to_le_bytes()[0],
        ])
    });
    let mut out = Vec::new();
    image
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut out, 90,
        ))
        .expect("encodes");
    out
}

/// Base64 of `data`, for the FB2 cover.
fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len() / 3 * 4 + 4);
    for chunk in data.chunks(3) {
        let group = u32::from_be_bytes([
            0,
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ]);
        for position in 0..4 {
            out.push(if position <= chunk.len() {
                char::from(ALPHABET[(group >> (18 - 6 * position) & 63) as usize])
            } else {
                '='
            });
        }
    }
    out
}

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
  <manifest><item id="cover" href="cover.jpg" media-type="image/jpeg" properties="cover-image"/>{manifest}</manifest>
  <spine>{spine}</spine>
</package>"##
    )
}

/// Write an EPUB at `path` holding `opf`, a cover and `chapters` stored chapters.
fn build_epub(path: &Path, opf: &str, chapters: usize) {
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
    writer.start_file("cover.jpg", stored).expect("entry");
    writer.write_all(&jpeg(600, 800)).expect("write");
    // Stored, so the archive really is about `chapters * CHAPTER_BYTES` on disk.
    let chapter = vec![b'x'; CHAPTER_BYTES];
    for number in 0..chapters {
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
    build_epub(&path, &opf, CHAPTER_COUNT);
    criterion.bench_function("epub_read_metadata_20mb", |bench| {
        bench.iter(|| epub::read_metadata(black_box(&path)));
    });
    criterion.bench_function("epub_write_metadata_20mb", |bench| {
        bench.iter(|| epub::write_metadata(black_box(&path), &metadata));
    });
    criterion.bench_function("epub_read_cover_20mb", |bench| {
        bench.iter(|| epub::read_cover(black_box(&path)));
    });
    criterion.bench_function("epub_read_publication_20mb", |bench| {
        bench.iter(|| epub::read_publication(black_box(&path)));
    });
    let publication = epub::read_publication(&path).expect("the EPUB reads");
    criterion.bench_function("epub_write_publication_20mb", |bench| {
        bench.iter(|| {
            let mut target = std::io::Cursor::new(Vec::new());
            epub::write_publication_to(black_box(&publication), &mut target)
        });
    });
}

/// Pages in the benchmark PDF and the size of each page's content stream.
const PAGE_COUNT: usize = 2_000;
const PAGE_BYTES: usize = 10_000;

/// A PDF 1.4 file with `PAGE_COUNT` pages, an information dictionary and a classic table.
fn build_pdf(path: &Path) {
    let page_count = PAGE_COUNT;
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        Vec::new(),
        b"<< /Title (Dune) /Author (Frank Herbert) /Producer (bench) >>".to_vec(),
    ];
    let mut kids = String::new();
    let content = vec![b'x'; PAGE_BYTES];
    for _ in 0..page_count {
        let page_number = objects.len() + 1;
        let _ = write!(kids, "{page_number} 0 R ");
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents {} 0 R >>",
                page_number + 1
            )
            .into_bytes(),
        );
        let mut stream = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
        stream.extend_from_slice(&content);
        stream.extend_from_slice(b"\nendstream");
        objects.push(stream);
    }
    objects[1] = format!("<< /Type /Pages /Kids [{kids}] /Count {page_count} >>").into_bytes();
    let mut data = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, body) in objects.iter().enumerate() {
        offsets.push(data.len());
        let _ = writeln!(data, "{} 0 obj", index + 1);
        data.extend_from_slice(body);
        data.extend_from_slice(b"\nendobj\n");
    }
    let xref = data.len();
    let _ = write!(data, "xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for offset in offsets {
        let _ = writeln!(data, "{offset:010} 00000 n ");
    }
    let _ = write!(
        data,
        "trailer\n<< /Size {} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    );
    std::fs::write(path, data).expect("write PDF");
}

fn pdf_benchmarks(criterion: &mut Criterion) {
    let folder = tempfile::tempdir().expect("temp dir");
    let original = folder.path().join("original.pdf");
    build_pdf(&original);
    let working = folder.path().join("book.pdf");
    std::fs::copy(&original, &working).expect("copy PDF");
    let metadata = pdf::read_metadata(&original).expect("readable PDF");
    let metadata = BookMetadata {
        tags: vec!["sf".to_owned(), "classic".to_owned()],
        ..metadata
    };

    criterion.bench_function("pdf_read_metadata_20mb", |bench| {
        bench.iter(|| pdf::read_metadata(black_box(&original)));
    });
    criterion.bench_function("pdf_read_cover_20mb", |bench| {
        bench.iter(|| pdf::read_cover(black_box(&original)));
    });
    // A US Letter page of 2,000 small filled squares in a grid of grey levels, drawn 1000 pixels
    // wide as the reader draws it.
    let mut squares = String::new();
    for index in 0..2000 {
        let (column, row) = (index % 40, index / 40);
        let grey = f64::from(index % 10) / 10.0;
        let _ = write!(
            squares,
            "{grey} g {} {} 12 12 re f ",
            20 + column * 14,
            40 + row * 14
        );
    }
    let mut document = pdf::Document::from_bytes(pdf_builder::one_page_pdf(
        "/MediaBox [0 0 612 792]",
        &squares,
    ))
    .expect("readable PDF");
    criterion.bench_function("pdf_draw_page", |bench| {
        bench.iter(|| document.draw_page(0, black_box(1000)).expect("draw"));
    });
    // A page of 50 lines of text, as a book's page might hold.
    let mut lines = String::from("BT /F1 11 Tf 72 740 Td 14 TL ");
    for line in 0..50 {
        let _ = write!(
            lines,
            "(Line {line}: the spice must flow, and the sand remembers every step.) ' "
        );
    }
    lines.push_str("ET");
    let mut text_page =
        pdf::Document::from_bytes(pdf_builder::one_page_pdf("/MediaBox [0 0 612 792]", &lines))
            .expect("readable PDF");
    criterion.bench_function("pdf_page_text", |bench| {
        bench.iter(|| text_page.page_text(black_box(0)).expect("text"));
    });
    let text = text_page.page_text(0).expect("text");
    criterion.bench_function("pdf_select_text", |bench| {
        bench.iter(|| text.select(black_box([100.0, 200.0]), [400.0, 600.0], [800.0, 1035.0]));
    });
    criterion.bench_function("pdf_write_metadata_20mb", |bench| {
        // Each write appends to the file, so every iteration starts from a fresh copy.
        bench.iter_batched(
            || std::fs::copy(&original, &working).expect("copy PDF"),
            |_| pdf::write_metadata(black_box(&working), &metadata),
            BatchSize::PerIteration,
        );
    });
}

fn mobi_benchmarks(criterion: &mut Criterion) {
    let folder = tempfile::tempdir().expect("temp dir");
    let path = folder.path().join("book.mobi");
    let records = |records: &[(u32, &str)]| {
        records
            .iter()
            .map(|&(kind, content)| (kind, content.as_bytes().to_vec()))
            .collect()
    };
    let spec = mobi_builder::MobiSpec {
        exth: Some(records(&[
            (100, "Herbert, Frank"),
            (101, "Ace"),
            (103, "<p>Spice</p>"),
            (104, "9780441013593"),
            (105, "sf; classic"),
            (106, "1965-08-01T00:00:00+00:00"),
            (503, "Dune"),
            (524, "en"),
        ])),
        text_records: 5_000,
        text_size: 4_096,
        kf8: true,
        images: vec![jpeg(600, 800)],
        ..mobi_builder::MobiSpec::default()
    };
    std::fs::write(&path, mobi_builder::build_mobi(&spec)).expect("write MOBI");
    let metadata = mobi::read_metadata(&path).expect("readable MOBI");

    criterion.bench_function("mobi_read_metadata_20mb", |bench| {
        bench.iter(|| mobi::read_metadata(black_box(&path)));
    });
    criterion.bench_function("mobi_write_metadata_20mb", |bench| {
        bench.iter(|| mobi::write_metadata(black_box(&path), &metadata));
    });
    criterion.bench_function("mobi_read_cover_20mb", |bench| {
        bench.iter(|| mobi::read_cover(black_box(&path)));
    });

    // About 20 MB of text: 1000 chapters of 110 paragraphs, spliced from skeletons and fragments.
    let azw3_path = folder.path().join("book.azw3");
    std::fs::write(
        &azw3_path,
        mobi_builder::build_kf8(1_000, 110, jpeg(600, 800)),
    )
    .expect("write AZW3");
    criterion.bench_function("azw3_read_publication_20mb", |bench| {
        bench.iter(|| mobi::read_publication(black_box(&azw3_path)));
    });

    // About 20 MB of MOBI 6 text over 1,000 pages, HUFF/CDIC compressed as Amazon's tools do.
    let mobi6_path = folder.path().join("old.mobi");
    let html = mobi_builder::mobi6_html(1_000, 135);
    std::fs::write(
        &mobi6_path,
        mobi_builder::build_mobi6(html.as_bytes(), &[jpeg(600, 800)], true),
    )
    .expect("write MOBI 6");
    criterion.bench_function("mobi6_huff_read_publication_20mb", |bench| {
        bench.iter(|| mobi::read_publication(black_box(&mobi6_path)));
    });
}

fn comic_benchmarks(criterion: &mut Criterion) {
    let folder = tempfile::tempdir().expect("temp dir");
    let path = folder.path().join("issue.cbz");
    let mut writer = ZipWriter::new(std::fs::File::create(&path).expect("create CBZ"));
    let page = vec![0x5a_u8; 50_000];
    for number in 0..400 {
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer
            .start_file(format!("{number:03}.jpg"), options)
            .expect("page");
        writer.write_all(&page).expect("page data");
    }
    writer
        .set_raw_comment(
            br#"{"ComicBookInfo/1.0": {"title": "Watchmen", "series": "Watchmen", "volume": 1,
            "credits": [{"person": "Moore, Alan", "role": "Writer"}], "tags": ["a", "b"]}}"#
                .to_vec()
                .into_boxed_slice(),
        )
        .expect("short comment");
    writer.finish().expect("finish CBZ");
    let metadata = comic::read_metadata(&path).expect("readable CBZ");

    criterion.bench_function("comic_read_metadata_20mb", |bench| {
        bench.iter(|| comic::read_metadata(black_box(&path)));
    });
    criterion.bench_function("comic_write_metadata_20mb", |bench| {
        bench.iter(|| comic::write_metadata(black_box(&path), &metadata));
    });
    criterion.bench_function("comic_read_cover_20mb", |bench| {
        bench.iter(|| comic::read_cover(black_box(&path)));
    });

    // A page as a scanner makes it, 1988 by 3056 pixels, drawn 1000 pixels wide as the reader
    // draws it.
    let scanned = folder.path().join("scanned.cbz");
    let mut writer = ZipWriter::new(std::fs::File::create(&scanned).expect("create CBZ"));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer.start_file("001.jpg", stored).expect("page");
    writer.write_all(&jpeg(1988, 3056)).expect("page data");
    writer.finish().expect("finish CBZ");
    let mut opened = comic::Comic::open(&scanned).expect("readable CBZ");
    criterion.bench_function("comic_draw_page", |bench| {
        bench.iter(|| opened.draw_page(0, black_box(1000)).expect("draw"));
    });

    // The same pages as a stored RAR 5 archive (a CBR), in reverse name order so the cover is
    // the last entry, and as a compressed 7-Zip archive (a CB7).
    let pages: Vec<(String, Vec<u8>)> = (0..400)
        .rev()
        .map(|number| (format!("{number:03}.jpg"), page.clone()))
        .collect();
    let rar = folder.path().join("issue.cbr");
    let spec = rar_builder::RarSpec {
        files: pages.clone(),
        ..rar_builder::RarSpec::default()
    };
    std::fs::write(&rar, rar_builder::build_rar5(&spec)).expect("write CBR");
    criterion.bench_function("cbr_read_cover_20mb", |bench| {
        bench.iter(|| comic::read_cover(black_box(&rar)));
    });

    let seven_zip = folder.path().join("issue.cb7");
    let mut writer = sevenz_rust2::ArchiveWriter::create(&seven_zip).expect("create CB7");
    for (name, data) in &pages {
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_file(name),
                Some(data.as_slice()),
            )
            .expect("page");
    }
    writer.finish().expect("finish CB7");
    criterion.bench_function("cb7_read_cover_20mb", |bench| {
        bench.iter(|| comic::read_cover(black_box(&seven_zip)));
    });
}

fn fb2_benchmarks(criterion: &mut Criterion) {
    let folder = tempfile::tempdir().expect("temp dir");
    let path = folder.path().join("book.fb2");
    let mut book = String::with_capacity(21_000_000);
    book.push_str(
        r##"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
 <description>
  <title-info>
   <genre>sf</genre>
   <author><first-name>Frank</first-name><last-name>Herbert</last-name></author>
   <book-title>Dune</book-title>
   <annotation><p>Spice.</p><p>Sand.</p></annotation>
   <lang>en</lang>
   <sequence name="Dune" number="1"/>
   <coverpage><image l:href="#cover.jpg"/></coverpage>
  </title-info>
  <document-info><author><nickname>maker</nickname></author><id>x</id></document-info>
  <publish-info><publisher>Ace</publisher><year>1965</year></publish-info>
 </description>
 <body>
"##,
    );
    let paragraph = "<p>The spice must flow, and the sand remembers every footstep.</p>\n";
    for number in 0..2_000 {
        write!(book, "  <section><title><p>Chapter {number}</p></title>").expect("write");
        for _ in 0..150 {
            book.push_str(paragraph);
        }
        book.push_str("  </section>\n");
    }
    book.push_str(" </body>\n<binary id=\"cover.jpg\" content-type=\"image/jpeg\">");
    book.push_str(&base64(&jpeg(600, 800)));
    book.push_str("</binary>\n</FictionBook>\n");
    std::fs::write(&path, book).expect("write FB2");
    let metadata = fb2::read_metadata(&path).expect("readable FB2");

    criterion.bench_function("fb2_read_metadata_20mb", |bench| {
        bench.iter(|| fb2::read_metadata(black_box(&path)));
    });
    criterion.bench_function("fb2_write_metadata_20mb", |bench| {
        bench.iter(|| fb2::write_metadata(black_box(&path), &metadata));
    });
    criterion.bench_function("fb2_read_cover_20mb", |bench| {
        bench.iter(|| fb2::read_cover(black_box(&path)));
    });
}

fn docx_benchmarks(criterion: &mut Criterion) {
    let folder = tempfile::tempdir().expect("temp dir");
    let path = folder.path().join("report.docx");
    let mut writer = ZipWriter::new(std::fs::File::create(&path).expect("create DOCX"));
    let openxml = "http://schemas.openxmlformats.org/";
    let parts = [
        (
            "[Content_Types].xml".to_owned(),
            format!(
                "<Types xmlns=\"{openxml}package/2006/content-types\"><Default Extension=\"xml\" \
                 ContentType=\"application/xml\"/></Types>"
            ),
        ),
        (
            "_rels/.rels".to_owned(),
            format!(
                "<Relationships xmlns=\"{openxml}package/2006/relationships\"><Relationship \
                 Id=\"rId1\" Type=\"{openxml}officeDocument/2006/relationships/officeDocument\" \
                 Target=\"word/document.xml\"/><Relationship Id=\"rId2\" \
                 Type=\"{openxml}package/2006/relationships/metadata/core-properties\" \
                 Target=\"docProps/core.xml\"/><Relationship Id=\"rId3\" \
                 Type=\"{openxml}officeDocument/2006/relationships/extended-properties\" \
                 Target=\"docProps/app.xml\"/></Relationships>"
            ),
        ),
        (
            "docProps/core.xml".to_owned(),
            format!(
                "<cp:coreProperties xmlns:cp=\"{openxml}package/2006/metadata/core-properties\" \
                 xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>Dune</dc:title>\
                 <dc:creator>Frank Herbert</dc:creator><cp:keywords>sf, classic</cp:keywords>\
                 <dc:language>en-US</dc:language></cp:coreProperties>"
            ),
        ),
        (
            "docProps/app.xml".to_owned(),
            format!(
                "<Properties xmlns=\"{openxml}officeDocument/2006/extended-properties\">\
                 <Company>Ace</Company></Properties>"
            ),
        ),
        (
            "word/document.xml".to_owned(),
            format!(
                "<w:document xmlns:w=\"{openxml}wordprocessingml/2006/main\" \
                 xmlns:a=\"{openxml}drawingml/2006/main\" \
                 xmlns:r=\"{openxml}officeDocument/2006/relationships\"><w:body>{}\
                 <w:p><w:r><w:drawing><a:blip r:embed=\"cover\"/></w:drawing></w:r></w:p>\
                 </w:body></w:document>",
                "<w:p><w:r><w:t>The spice must flow.</w:t></w:r></w:p>".repeat(20_000)
            ),
        ),
        (
            "word/_rels/document.xml.rels".to_owned(),
            format!(
                "<Relationships xmlns=\"{openxml}package/2006/relationships\"><Relationship \
                 Id=\"cover\" Type=\"{openxml}officeDocument/2006/relationships/image\" \
                 Target=\"media/cover.jpg\"/></Relationships>"
            ),
        ),
    ];
    for (name, content) in parts {
        writer
            .start_file(name, SimpleFileOptions::default())
            .expect("part");
        writer.write_all(content.as_bytes()).expect("part data");
    }
    let image = vec![0x5a_u8; 95_000];
    for number in 0..200 {
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer
            .start_file(format!("word/media/image{number}.png"), options)
            .expect("image");
        writer.write_all(&image).expect("image data");
    }
    writer
        .start_file("word/media/cover.jpg", SimpleFileOptions::default())
        .expect("cover");
    writer.write_all(&jpeg(600, 800)).expect("cover data");
    writer.finish().expect("finish DOCX");
    let metadata = docx::read_metadata(&path).expect("readable DOCX");

    criterion.bench_function("docx_read_metadata_20mb", |bench| {
        bench.iter(|| docx::read_metadata(black_box(&path)));
    });
    criterion.bench_function("docx_write_metadata_20mb", |bench| {
        bench.iter(|| docx::write_metadata(black_box(&path), &metadata));
    });
    criterion.bench_function("docx_read_cover_20mb", |bench| {
        bench.iter(|| docx::read_cover(black_box(&path)));
    });
}

fn text_benchmarks(criterion: &mut Criterion) {
    let folder = tempfile::tempdir().expect("temp dir");
    let paragraph = "The spice must flow, and the sand remembers every footstep.\n\n";
    let body = paragraph.repeat(20_000_000 / paragraph.len());

    let text_path = folder.path().join("book.txt");
    std::fs::write(&text_path, format!("Dune\n\n\nFrank Herbert\n{body}")).expect("write TXT");
    criterion.bench_function("txt_read_metadata_20mb", |bench| {
        bench.iter(|| txt::read_metadata(black_box(&text_path)));
    });
    criterion.bench_function("txt_read_publication_20mb", |bench| {
        bench.iter(|| txt::read_publication(black_box(&text_path), &txt::TextOptions::default()));
    });

    let html_path = folder.path().join("book.html");
    let mut page = String::with_capacity(body.len() * 2);
    page.push_str(
        r#"<!DOCTYPE html><html><head><title>Dune</title><meta name="author" content="Frank Herbert">
<meta name="dc.language" content="en"><meta name="subject" content="sf, classic">
<!-- SERIES="Dune [1]" RATING="8" --><style>p { margin: 0 }</style></head><body>"#,
    );
    for line in body.lines().filter(|line| !line.is_empty()) {
        page.push_str("<p>");
        page.push_str(line);
        page.push_str("</p>\n");
    }
    page.push_str("</body></html>");
    std::fs::write(&html_path, page).expect("write HTML");
    criterion.bench_function("html_read_metadata_20mb", |bench| {
        bench.iter(|| html::read_metadata(black_box(&html_path)));
    });

    // About 20 MB of HTML in 200 linked chapters of tag soup (paragraphs left open), a style
    // sheet and a picture.
    let site = folder.path().join("site");
    std::fs::create_dir_all(site.join("text")).expect("make the site");
    std::fs::write(site.join("style.css"), "p { margin: 0 }").expect("write CSS");
    std::fs::write(site.join("pic.jpg"), jpeg(600, 800)).expect("write picture");
    let mut index = String::from("<html><head><title>Dune</title></head><body><ul>");
    let paragraph = "<p class=text>The keeper climbed the stairs at dusk and trimmed the wick, \
        as every keeper before him had done, while the sea beat on the rocks below &amp; the \
        gulls settled on the gallery rail.\n";
    for chapter in 0..200 {
        write!(
            index,
            "<li><a href=\"text/ch{chapter}.html\">Chapter {chapter}</a>"
        )
        .expect("writing to a String cannot fail");
        let mut html = format!(
            "<html><head><title>Chapter {chapter}</title><link rel=stylesheet \
             href=../style.css></head><body><h1>Chapter {chapter}</h1><img src=../pic.jpg>"
        );
        for _ in 0..560 {
            html.push_str(paragraph);
        }
        std::fs::write(site.join(format!("text/ch{chapter}.html")), html).expect("write chapter");
    }
    std::fs::write(site.join("index.html"), index).expect("write index");
    let index_path = site.join("index.html");
    criterion.bench_function("html_read_publication_20mb", |bench| {
        bench.iter(|| html::read_publication(black_box(&index_path)));
    });

    let archive_path = folder.path().join("book.txtz");
    let mut writer = ZipWriter::new(std::fs::File::create(&archive_path).expect("create TXTZ"));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer.start_file("index.txt", stored).expect("text");
    writer.write_all(body.as_bytes()).expect("text data");
    writer.start_file("metadata.opf", stored).expect("package");
    writer
        .write_all(package().as_bytes())
        .expect("package data");
    writer.finish().expect("finish TXTZ");
    let metadata = extz::read_metadata(&archive_path).expect("readable TXTZ");
    criterion.bench_function("txtz_read_metadata_20mb", |bench| {
        bench.iter(|| extz::read_metadata(black_box(&archive_path)));
    });
    criterion.bench_function("txtz_write_metadata_20mb", |bench| {
        bench.iter(|| extz::write_metadata(black_box(&archive_path), &metadata));
    });
}

/// The body of a title page with a 600 by 800 picture, drawn as a cover.
#[cfg(feature = "render")]
const TITLE_PAGE: &str = r#"<h1>Dune</h1><p class="author">Frank Herbert</p><img src="../images/sand.jpg" alt=""/><p>A stunning blend of adventure and mysticism, environmentalism and politics.</p>"#;

/// Write an EPUB at `path` with no cover image and one page, with a stylesheet, whose `<body>`
/// holds `body`.
#[cfg(feature = "render")]
fn build_page_epub(path: &Path, body: &str) {
    let page = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>Dune</title><link rel="stylesheet" type="text/css" href="../styles/book.css"/></head><body>{body}</body></html>"#
    );
    let entries: [(&str, Vec<u8>); 5] = [
        (
            "META-INF/container.xml",
            br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#.to_vec(),
        ),
        (
            "OEBPS/content.opf",
            br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Dune</dc:title><dc:identifier id="id">x</dc:identifier></metadata><manifest><item id="t" href="text/title.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="t"/></spine></package>"#.to_vec(),
        ),
        (
            "OEBPS/text/title.xhtml",
            page.into_bytes(),
        ),
        (
            "OEBPS/styles/book.css",
            b"h1 { text-align: center; font-size: 3em; margin-top: 2em }
              .author { text-align: center; font-style: italic }
              img { display: block; margin: 1em auto; max-width: 60% }"
                .to_vec(),
        ),
        ("OEBPS/images/sand.jpg", jpeg(600, 800)),
    ];
    let mut writer = ZipWriter::new(std::fs::File::create(path).expect("create EPUB"));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer.start_file("mimetype", stored).expect("entry");
    writer.write_all(b"application/epub+zip").expect("write");
    for (name, data) in entries {
        writer
            .start_file(name, SimpleFileOptions::default())
            .expect("entry");
        writer.write_all(&data).expect("write");
    }
    writer.finish().expect("finish EPUB");
}

/// Drawing a cover, and thumbnails of a library's covers.
fn cover_benchmarks(criterion: &mut Criterion) {
    criterion.bench_function("generate_cover", |bench| {
        let design = CoverDesign::new("The Left Hand of Darkness")
            .authors(&["Ursula K. Le Guin"])
            .series("Hainish Cycle", 6.0);
        bench.iter(|| black_box(&design).render());
    });

    let folder = tempfile::tempdir().expect("temp dir");
    #[cfg(feature = "render")]
    {
        let book = folder.path().join("title_page.epub");
        build_page_epub(&book, TITLE_PAGE);
        criterion.bench_function("epub_draw_title_page", |bench| {
            bench.iter(|| epub::read_cover(black_box(&book)));
        });
    }
    let picture = jpeg(1200, 1800);
    let covers: Vec<(BookId, PathBuf)> = (0..64)
        .map(|id| {
            let path = folder.path().join(format!("{id}.jpg"));
            std::fs::write(&path, &picture).expect("write cover");
            (BookId::new(id), path)
        })
        .collect();
    criterion.bench_function("thumbnails_create_64", |bench| {
        bench.iter_batched(
            || tempfile::tempdir().expect("cache dir"),
            |cache_folder| {
                let cache = ThumbnailCache::open(cache_folder.path(), 200, 300).expect("cache");
                cache.refresh(black_box(&covers)).expect("refresh")
            },
            BatchSize::PerIteration,
        );
    });
    let cache = ThumbnailCache::open(folder.path().join("cache"), 200, 300).expect("cache");
    cache.refresh(&covers).expect("first refresh");
    criterion.bench_function("thumbnails_current_64", |bench| {
        bench.iter(|| cache.refresh(black_box(&covers)));
    });
}

/// Books in the benchmark import folder.
const IMPORT_BOOK_COUNT: usize = 100;

/// Reading the metadata and covers of a folder of books to add, one folder per book.
fn import_benchmarks(criterion: &mut Criterion) {
    let folder = tempfile::tempdir().expect("temp dir");
    let opf = package();
    for number in 0..IMPORT_BOOK_COUNT {
        let book = folder.path().join(format!("book {number}"));
        std::fs::create_dir(&book).expect("book folder");
        build_epub(&book.join("Dune - Frank Herbert.epub"), &opf, 10);
        std::fs::write(
            book.join("Dune - Frank Herbert.txt"),
            "Dune\n\n\nFrank Herbert\n",
        )
        .expect("write TXT");
    }
    let pattern = FileNamePattern::default();
    let context = ReadContext::now();
    criterion.bench_function("import_scan_folder_100_books", |bench| {
        bench.iter(|| import::scan_folder(black_box(folder.path()), true, &pattern, &context));
    });
}

/// Laying out, resizing and drawing a long chapter, finding places in it and choosing and
/// outlining its text, as the reader does.
#[cfg(feature = "render")]
fn reader_benchmarks(criterion: &mut Criterion) {
    use loreforge_formats::render::{Colours, Font, PageStyle, Window};

    let paragraph = "<p>The spice must flow, and the sand remembers every footstep that crosses \
        it. Paul watched the dunes shift under the twin moons and counted the hours to dawn.</p>";
    let chapter = format!("<h1>Chapter One</h1>{}", paragraph.repeat(300));
    let folder = tempfile::tempdir().expect("temp dir");
    let path = folder.path().join("chapter.epub");
    build_page_epub(&path, &chapter);
    let mut book = epub::Book::open(&path).expect("open the book");
    let window = Window {
        width: 1000,
        height: 1400,
        scale: 1.5,
    };
    criterion.bench_function("epub_search_chapter", |bench| {
        bench.iter(|| book.search(black_box("twin moons")).expect("search"));
    });
    criterion.bench_function("epub_lay_out_chapter", |bench| {
        bench.iter(|| {
            book.lay_out(0, black_box(window), &PageStyle::default())
                .expect("lay out")
        });
    });
    let styled = PageStyle {
        font: Font::Serif,
        line_spacing: Some(1.5),
        margin: 40,
        colours: Some(Colours {
            text: [67, 52, 34],
            background: [244, 236, 216],
            link: [140, 70, 20],
        }),
    };
    criterion.bench_function("epub_lay_out_styled_chapter", |bench| {
        bench.iter(|| {
            book.lay_out(0, black_box(window), black_box(&styled))
                .expect("lay out")
        });
    });
    let mut page = book
        .lay_out(0, window, &PageStyle::default())
        .expect("lay out");
    let narrower = Window {
        width: 800,
        ..window
    };
    let mut narrow = false;
    criterion.bench_function("epub_resize_chapter", |bench| {
        bench.iter(|| {
            narrow = !narrow;
            page.resize(if narrow { narrower } else { window });
            page.content_height()
        });
    });
    page.resize(window);
    let middle = page.content_height() / 2;
    criterion.bench_function("epub_draw_chapter_view", |bench| {
        bench.iter(|| page.draw(black_box(middle)));
    });
    let middle_place = page.place_at(middle).expect("text is shown").path;
    criterion.bench_function("epub_sentences_to_read_aloud", |bench| {
        bench.iter(|| page.sentences(black_box(Some(middle_place.as_str()))));
    });
    criterion.bench_function("epub_find_place", |bench| {
        bench.iter(|| page.place_at(black_box(middle)).expect("text is shown"));
    });
    let place = page.place_at(middle).expect("text is shown");
    criterion.bench_function("epub_find_place_again", |bench| {
        bench.iter(|| page.place_offset(black_box(&place.path)).expect("found"));
    });
    // Dragging over a few lines in the middle of the chapter, as a reader chooses text.
    #[expect(
        clippy::cast_precision_loss,
        reason = "a chapter's height is far below f32's range"
    )]
    let from = [100.0, middle as f32];
    let to = [800.0, from[1] + 120.0];
    criterion.bench_function("epub_select_text", |bench| {
        bench.iter(|| {
            page.select(black_box(from), black_box(to))
                .expect("text chosen")
        });
    });
    let chosen = page.select(from, to).expect("text chosen");
    criterion.bench_function("epub_outline_highlight", |bench| {
        bench.iter(|| page.outline_range(black_box(&chosen.start), black_box(&chosen.end)));
    });
}

/// Without the layout engine there is nothing to measure.
#[cfg(not(feature = "render"))]
fn reader_benchmarks(_criterion: &mut Criterion) {}

criterion_group!(
    benches,
    opf_benchmarks,
    pdf_benchmarks,
    mobi_benchmarks,
    comic_benchmarks,
    fb2_benchmarks,
    docx_benchmarks,
    text_benchmarks,
    cover_benchmarks,
    reader_benchmarks,
    import_benchmarks
);
criterion_main!(benches);
