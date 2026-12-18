//! PDF metadata checked against Calibre's `ebook-meta` (opt-in: set `LOREFORGE_CALIBREDB` to
//! `calibredb`; `ebook-meta` is found next to it).
//!
//! As for EPUB, `ebook-meta --to-opf` reports what Calibre read, and LoreForge must read the
//! same. `LOREFORGE_REAL_BOOKS` adds every PDF in a folder of real books, checked on temporary
//! copies; the originals are never written.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use common::{calibre_reads, files_below};
use loreforge_core::library::model::Rating;
use loreforge_formats::{BookMetadata, Series, pdf};

mod common;

/// Write a one-page PDF with `info` as the information dictionary's body and, if given,
/// `xmp` as the content of an XMP packet's `rdf:RDF`.
fn build_pdf(path: &Path, info: &str, xmp: Option<&str>) {
    let packet = xmp.map(|body| {
        format!(
            "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
             <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
             <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" \
             xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" \
             xmlns:xmpidq=\"http://ns.adobe.com/xmp/Identifier/qual/1.0/\" \
             xmlns:prism=\"http://prismstandard.org/namespaces/basic/2.0/\" \
             xmlns:pdfx=\"http://ns.adobe.com/pdfx/1.3/\" \
             xmlns:calibre=\"http://calibre-ebook.com/xmp-namespace\" \
             xmlns:calibreSI=\"http://calibre-ebook.com/xmp-namespace-series-index\">\n\
             {body}\n</rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>"
        )
        .into_bytes()
    });
    let catalog = if packet.is_some() {
        "<< /Type /Catalog /Pages 2 0 R /Metadata 5 0 R >>"
    } else {
        "<< /Type /Catalog /Pages 2 0 R >>"
    };
    let mut objects: Vec<Vec<u8>> = vec![
        catalog.as_bytes().to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>".to_vec(),
        format!("<< {info} >>").into_bytes(),
    ];
    if let Some(packet) = &packet {
        let mut stream = format!(
            "<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n",
            packet.len()
        )
        .into_bytes();
        stream.extend_from_slice(packet);
        stream.extend_from_slice(b"\nendstream");
        objects.push(stream);
    }
    let mut data = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in objects.iter().enumerate() {
        offsets.push(data.len());
        let _ = writeln!(data, "{} 0 obj", number + 1);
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
        "trailer\n<< /Size {} /Root 1 0 R /Info 4 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    );
    std::fs::write(path, data).expect("write PDF");
}

/// A full `rdf:Description` as Calibre writes it, with `date` as `xmp:MetadataDate`.
fn calibre_description(date: &str) -> String {
    format!(
        r#"<rdf:Description rdf:about="">
<dc:title><rdf:Alt><rdf:li xml:lang="x-default">XMP Title</rdf:li></rdf:Alt></dc:title>
<dc:description><rdf:Alt><rdf:li xml:lang="x-default">&lt;p&gt;Spice&lt;/p&gt;</rdf:li></rdf:Alt></dc:description>
<dc:creator><rdf:Seq><rdf:li>Frank Herbert</rdf:li><rdf:li>Brian Herbert</rdf:li></rdf:Seq></dc:creator>
<dc:subject><rdf:Bag><rdf:li>sf</rdf:li><rdf:li>classic</rdf:li></rdf:Bag></dc:subject>
<dc:publisher><rdf:Bag><rdf:li>Ace</rdf:li></rdf:Bag></dc:publisher>
<dc:date><rdf:Seq><rdf:li>1965-08-01T00:00:00-05:00</rdf:li></rdf:Seq></dc:date>
<dc:language><rdf:Bag><rdf:li>en</rdf:li><rdf:li>fr</rdf:li></rdf:Bag></dc:language>
<xmp:Identifier><rdf:Bag><rdf:li rdf:parseType="Resource"><xmpidq:Scheme>goodreads</xmpidq:Scheme><rdf:value>123</rdf:value></rdf:li></rdf:Bag></xmp:Identifier>
<xmp:MetadataDate>{date}</xmp:MetadataDate>
<calibre:rating>7</calibre:rating>
<calibre:series rdf:parseType="Resource"><rdf:value>Dune</rdf:value><calibreSI:series_index>2.50</calibreSI:series_index></calibre:series>
<calibre:title_sort>Title, XMP</calibre:title_sort>
<calibre:author_sort>Herbert, Frank &amp; Herbert, Brian</calibre:author_sort>
</rdf:Description>"#
    )
}

/// Probe cases: `(name, information dictionary body, XMP body)`.
fn read_cases() -> Vec<(&'static str, String, Option<String>)> {
    let full = calibre_description("2020-01-01T00:00:00Z");
    vec![
        ("info_basic", "/Title (Dune) /Author (Frank Herbert & Brian Herbert) /Keywords (x, y,, z) /Subject (Desert)".into(), None),
        ("info_isbns", "/Title (T) /Keywords (sf, 978-0-441-01359-3, 0441013597)".into(), None),
        ("info_doi", "/Title (Paper 10.1234/abc.def) /Producer (isbn 0441013597)".into(), None),
        ("info_multiline", "/Title (Line one\\nLine two) /Author (\\nHidden)".into(), None),
        ("info_utf16", "/Title <FEFF0044007500F10065> /Author (Tom and Jerry)".into(), None),
        ("info_pdfdoc", "/Title (Caf\\351 \\223) /Keywords ( , )".into(), None),
        ("xmp_full", "/Title (Info Title) /Author (Info Author) /Keywords (info tag)".into(), Some(full.clone())),
        ("xmp_info_newer", "/Title (Info Title) /Author (Info Author) /Keywords (info tag) /ModDate (D:20300101000000Z)".into(), Some(full.clone())),
        ("xmp_info_older", "/Title (Info Title) /ModDate (D:20100101000000Z)".into(), Some(full)),
        ("xmp_title_only", "/Author (Info Author) /Keywords (info tag)".into(), Some(r#"<rdf:Description rdf:about=""><dc:title><rdf:Alt><rdf:li xml:lang="x-default">Only Title</rdf:li></rdf:Alt></dc:title></rdf:Description>"#.into())),
        ("xmp_create_date", "/Title (T)".into(), Some(r#"<rdf:Description rdf:about=""><xmp:CreateDate>2011-03-04T05:06:07+01:00</xmp:CreateDate><xmp:ModifyDate>2012-01-01T00:00:00Z</xmp:ModifyDate></rdf:Description>"#.into())),
        ("xmp_alt_languages", "/Title (T)".into(), Some(r#"<rdf:Description rdf:about=""><dc:title><rdf:Alt><rdf:li xml:lang="fr">Titre</rdf:li><rdf:li xml:lang="x-default">Default</rdf:li></rdf:Alt></dc:title><dc:description><rdf:Alt><rdf:li xml:lang="fr">Seulement</rdf:li></rdf:Alt></dc:description></rdf:Description>"#.into())),
        ("xmp_plain_values", "/Title (T)".into(), Some(r#"<rdf:Description rdf:about=""><dc:creator>Plain Creator</dc:creator><dc:subject>plain, tag</dc:subject><dc:publisher>Plain Pub</dc:publisher></rdf:Description>"#.into())),
        ("xmp_duplicates", "/Title (T)".into(), Some(r#"<rdf:Description rdf:about=""><dc:subject><rdf:Bag><rdf:li>A</rdf:li><rdf:li>a</rdf:li><rdf:li>A</rdf:li><rdf:li> </rdf:li></rdf:Bag></dc:subject><dc:creator><rdf:Seq><rdf:li>X and Y</rdf:li><rdf:li>X</rdf:li></rdf:Seq></dc:creator></rdf:Description>"#.into())),
        ("xmp_dc_identifier_isbn", "/Title (T)".into(), Some(r#"<rdf:Description rdf:about=""><dc:identifier>urn:isbn:9780441013593</dc:identifier></rdf:Description>"#.into())),
        ("xmp_prism", "/Title (T)".into(), Some(r#"<rdf:Description rdf:about=""><prism:doi>doi:10.5555/12345678</prism:doi><pdfx:isbn>0-441-01359-7</pdfx:isbn></rdf:Description>"#.into())),
        ("xmp_identifier_oddities", "/Title (T)".into(), Some(r#"<rdf:Description rdf:about=""><xmp:Identifier><rdf:Bag><rdf:li rdf:parseType="Resource"><xmpidq:Scheme>My:Scheme</xmpidq:Scheme><rdf:value> a,b </rdf:value></rdf:li><rdf:li>bare</rdf:li><rdf:li><rdf:Description><xmpidq:Scheme>URL</xmpidq:Scheme><rdf:value>http://x.test</rdf:value></rdf:Description></rdf:li></rdf:Bag></xmp:Identifier></rdf:Description>"#.into())),
        ("xmp_ratings", "/Title (T)".into(), Some(r#"<rdf:Description rdf:about=""><calibre:rating>12</calibre:rating><calibre:rating>4.6</calibre:rating><calibre:series rdf:parseType="Resource"><rdf:value>S</rdf:value></calibre:series></rdf:Description>"#.into())),
        ("xmp_spaces", "/Title (T)".into(), Some(r#"<rdf:Description rdf:about=""><dc:title><rdf:Alt><rdf:li xml:lang="x-default">  Spaced   Title </rdf:li></rdf:Alt></dc:title><dc:creator><rdf:Seq><rdf:li> Spaced  Name </rdf:li></rdf:Seq></dc:creator></rdf:Description>"#.into())),
        ("xmp_languages", "/Title (T)".into(), Some(r#"<rdf:Description rdf:about=""><dc:language><rdf:Bag><rdf:li>und</rdf:li></rdf:Bag></dc:language></rdf:Description>"#.into())),
        ("xmp_info_isbn_kept", "/Title (T) /Keywords (sf, 9780441013593)".into(), Some(r#"<rdf:Description rdf:about=""><dc:title><rdf:Alt><rdf:li xml:lang="x-default">X</rdf:li></rdf:Alt></dc:title></rdf:Description>"#.into())),
        ("xmp_broken", "/Title (Info Wins)".into(), Some("<rdf:Description><unclosed>".into())),
    ]
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn reading_matches_calibre() {
    let folder = tempfile::tempdir().expect("temp dir");
    let mut mismatches = Vec::new();
    for (name, info, xmp) in read_cases() {
        let path = folder.path().join(format!("{name}.pdf"));
        build_pdf(&path, &info, xmp.as_deref());

        let ours = pdf::read_metadata(&path).expect("LoreForge reads the PDF");
        let calibre = calibre_reads(&path);

        if ours != calibre {
            mismatches.push(format!(
                "{name}\n  ours:    {ours:?}\n  calibre: {calibre:?}"
            ));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// Every field set, with values that survive Calibre's reading unchanged.
fn full_metadata() -> BookMetadata {
    BookMetadata {
        title: Some("Dune: Part One <Special> & More \u{e9}".to_owned()),
        title_sort: Some("Dune Part One".to_owned()),
        authors: vec!["Frank Herbert".to_owned(), "Brian Herbert".to_owned()],
        author_sort: Some("Herbert, Frank & Herbert, Brian".to_owned()),
        tags: vec![
            "sf".to_owned(),
            "classic".to_owned(),
            "\u{e9}t\u{e9}".to_owned(),
        ],
        series: Some(Series {
            name: "Dune".to_owned(),
            index: 1.5,
        }),
        publisher: Some("Ace & Co".to_owned()),
        published: Some("1965-08-02T05:00:00Z".parse().expect("timestamp")),
        languages: vec!["eng".to_owned(), "fra".to_owned()],
        identifiers: BTreeMap::from([
            ("goodreads".to_owned(), "123".to_owned()),
            ("isbn".to_owned(), "9780441013593".to_owned()),
        ]),
        comments: Some("<p>Spice &amp; <b>sand</b></p>".to_owned()),
        rating: Rating::from_half_stars(8),
    }
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn calibre_reads_what_loreforge_writes() {
    let folder = tempfile::tempdir().expect("temp dir");
    let minimal = BookMetadata {
        title: Some("Plain".to_owned()),
        authors: vec!["Nobody".to_owned()],
        ..BookMetadata::default()
    };
    let starts: [(&str, &str, Option<&str>); 2] = [
        ("bare", "/Producer (Some Tool) /Subject (Old subject)", None),
        (
            "with_xmp",
            "/Title (Old)",
            Some(
                r#"<rdf:Description rdf:about=""><xmp:CreatorTool>Kept</xmp:CreatorTool><dc:title><rdf:Alt><rdf:li xml:lang="x-default">Old</rdf:li></rdf:Alt></dc:title></rdf:Description>"#,
            ),
        ),
    ];
    for (start, info, xmp) in starts {
        for (label, metadata) in [("full", full_metadata()), ("minimal", minimal.clone())] {
            let path = folder.path().join(format!("{start}-{label}.pdf"));
            build_pdf(&path, info, xmp);

            pdf::write_metadata(&path, &metadata).expect("LoreForge writes the PDF");

            assert_eq!(calibre_reads(&path), metadata, "{start}, {label}");
            assert_eq!(pdf::read_metadata(&path).expect("reads back"), metadata);
        }
    }
}

#[test]
#[ignore = "needs Calibre and real books: set LOREFORGE_CALIBREDB and LOREFORGE_REAL_BOOKS"]
fn real_pdfs_read_and_rewrite_like_calibre() {
    let source = PathBuf::from(
        std::env::var_os("LOREFORGE_REAL_BOOKS").expect("LOREFORGE_REAL_BOOKS names a folder"),
    );
    let folder = tempfile::tempdir().expect("temp dir");
    let mut mismatches = Vec::new();
    let originals = files_below(&source, "pdf");
    for (number, original) in originals.iter().enumerate() {
        let path = folder.path().join(format!("real{number}.pdf"));
        std::fs::copy(original, &path).expect("copy PDF");
        let name = original.display();

        let ours = pdf::read_metadata(&path).expect("LoreForge reads the PDF");
        let calibre = calibre_reads(&path);
        if ours != calibre {
            mismatches.push(format!(
                "{name}\n  ours:    {ours:?}\n  calibre: {calibre:?}"
            ));
            continue;
        }

        pdf::write_metadata(&path, &ours).expect("LoreForge rewrites the PDF");
        let rewritten = calibre_reads(&path);
        if rewritten != ours {
            mismatches.push(format!(
                "rewritten {name}\n  ours:    {ours:?}\n  calibre: {rewritten:?}"
            ));
        }
        assert_eq!(pdf::read_metadata(&path).expect("reads back"), ours);
    }
    assert!(
        !originals.is_empty(),
        "no PDF files below {}",
        source.display()
    );
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
