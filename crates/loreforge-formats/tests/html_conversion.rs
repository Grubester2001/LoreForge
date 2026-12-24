//! HTML books read into a `Publication`: books of linked documents, style sheets and pictures
//! written to a temporary folder, read as Calibre's HTML input reads them.

use std::io::Cursor;
use std::path::Path;

use loreforge_formats::convert::Publication;
use loreforge_formats::html::read_publication;
use loreforge_formats::{FormatError, ReadContext, epub};

/// A one-pixel PNG.
const PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, b'I', b'H', b'D', b'R', 0, 0, 0,
    1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 0x90, 0x77, 0x53, 0xDE,
];

/// Write `files` (path and contents) under `folder`, making their folders.
fn write_files(folder: &Path, files: &[(&str, &[u8])]) {
    for (path, contents) in files {
        let path = folder.join(path);
        std::fs::create_dir_all(path.parent().expect("files are in a folder"))
            .expect("make the folder");
        std::fs::write(path, contents).expect("write the file");
    }
}

/// A book in `folder`: `book/index.html` links to chapter one and two in `book/text`; chapter
/// one links to three, three to four, and so on to seven, one level past the last Calibre
/// follows. Style sheets import one another and name a background picture, which with the
/// pictures lies outside `book`.
fn write_book(folder: &Path) {
    let chain: Vec<(String, String)> = (3..=7)
        .map(|number| {
            (
                format!("book/text/ch{number}.html"),
                format!(
                    "<html><body><h1>Chapter {number}</h1><p>Part {number}.\
                     <a href=\"ch{}.html\">on</a></body></html>",
                    number + 1
                ),
            )
        })
        .collect();
    let mut files: Vec<(&str, &[u8])> = vec![
        (
            "book/index.html",
            concat!(
                "<html><head><title>The Lighthouse Keeper</title>",
                "<meta name=\"author\" content=\"Ann Lee\">",
                "<link rel=\"stylesheet\" href=\"css/style.css\"></head>",
                "<body class=\"main\"><h1>Contents</h1><ul>",
                "<li><a href=\"text/ch1.html\">One</a><li><a href=\"text/ch2.html\">Two</a>",
                "<li><a href=\"http://example.com/\">Web</a><li><a href=\"missing.html\">Gone</a>",
                "</ul></body></html>"
            )
            .as_bytes(),
        ),
        (
            "book/text/ch1.html",
            concat!(
                "<html><head><title>One</title><link rel=stylesheet href=\"../css/style.css\">",
                "<style>p.x { background: url(\"../../art/dot.png\") }</style></head><body>",
                "<h1>Chapter One</h1><p class=x>The lamp was lit at dusk.",
                "<p><img src=\"../../art/pic.png\" alt=\"pic\"><p>See <a href=\"ch3.html#storm\">",
                "the storm</a> and <a name=here>here</a>.<script>var x = 1 < 2;</script>",
                "<p><a href=\"ch2.html\">next</a></body></html>"
            )
            .as_bytes(),
        ),
        (
            "book/text/ch2.html",
            b"<html><body><h1>Chapter Two</h1><p>Ships. <a href=\"ch1.html#here\">back</a>",
        ),
        (
            "book/css/style.css",
            b"@import \"more.css\";\nbody { background: url(../../art/bg.png) }\n",
        ),
        ("book/css/more.css", b"h1 { color: red }\n"),
        ("art/pic.png", PNG),
        ("art/dot.png", PNG),
        ("art/bg.png", PNG),
    ];
    files.extend(
        chain
            .iter()
            .map(|(path, html)| (path.as_str(), html.as_bytes())),
    );
    write_files(folder, &files);
    // Chapter three holds the place chapter one links to.
    let three = folder.join("book/text/ch3.html");
    let html = std::fs::read_to_string(&three).expect("chapter three");
    std::fs::write(
        &three,
        html.replace("<p>Part 3.", "<p id=\"storm\">Part 3."),
    )
    .expect("rewrite chapter three");
}

/// The book [`write_book`] writes, read.
fn read_book() -> (tempfile::TempDir, Publication) {
    let folder = tempfile::tempdir().expect("temp dir");
    write_book(folder.path());
    let book = read_publication(&folder.path().join("book/index.html")).expect("the book reads");
    (folder, book)
}

/// A resource's text, which must be UTF-8.
fn text_of<'a>(book: &'a Publication, path: &str) -> &'a str {
    let resource = book
        .resource(path)
        .unwrap_or_else(|| panic!("{path} is in the book"));
    std::str::from_utf8(&resource.data).expect("the resource is UTF-8")
}

/// Fail unless `xml` (the page at `path`) is well-formed: every element closed, in order.
fn assert_well_formed(xml: &str, path: &str) {
    let mut reader = quick_xml::Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Eof) => break,
            Ok(_) => {}
            Err(error) => panic!("{path} is not well-formed: {error}\n{xml}"),
        }
    }
}

#[test]
fn links_are_followed_depth_first_for_five_levels() {
    let (_folder, book) = read_book();

    let spine: Vec<&str> = book.spine.iter().map(|item| item.path.as_str()).collect();

    // As Calibre orders them; chapter seven is six links from the start, so it is kept but is
    // not part of the spine.
    assert_eq!(
        spine,
        [
            "book/index.html",
            "book/text/ch1.html",
            "book/text/ch3.html",
            "book/text/ch4.html",
            "book/text/ch5.html",
            "book/text/ch6.html",
            "book/text/ch2.html"
        ]
    );
    assert!(book.resource("book/text/ch7.html").is_some());
    assert!(book.resource("book/missing.html").is_none());
    assert_eq!(
        book.metadata.title.as_deref(),
        Some("The Lighthouse Keeper")
    );
    assert_eq!(book.metadata.authors, ["Ann Lee"]);
}

#[test]
fn style_sheets_pictures_and_imports_are_gathered() {
    let (_folder, book) = read_book();

    let others: Vec<(&str, &str)> = book
        .resources
        .iter()
        .filter(|resource| !resource.is_document())
        .map(|resource| (resource.path.as_str(), resource.media_type.as_str()))
        .collect();

    assert_eq!(
        others,
        [
            ("book/css/style.css", "text/css"),
            ("art/dot.png", "image/png"),
            ("art/pic.png", "image/png"),
            ("book/css/more.css", "text/css"),
            ("art/bg.png", "image/png")
        ]
    );
}

#[test]
fn pages_are_well_formed_xhtml_with_their_heads() {
    let (_folder, book) = read_book();

    for page in book
        .resources
        .iter()
        .filter(|resource| resource.is_document())
    {
        assert_well_formed(text_of(&book, &page.path), &page.path);
    }
    let one = text_of(&book, "book/text/ch1.html");
    assert!(one.contains("<title>One</title>"), "{one}");
    assert!(one.contains(r#"<link rel="stylesheet" type="text/css" href="../css/style.css"/>"#));
    assert!(
        one.contains(r#"<p class="x">The lamp was lit at dusk.</p>"#),
        "{one}"
    );
    assert!(one.contains(r#"<a id="here">here</a>"#), "{one}");
    assert!(!one.contains("<script"), "{one}");
    let index = text_of(&book, "book/index.html");
    assert!(index.contains(r#"<body class="main">"#), "{index}");
    assert!(index.contains(r#"href="http://example.com/""#), "{index}");
}

#[test]
fn links_spelled_unlike_their_file_are_rewritten() {
    let folder = tempfile::tempdir().expect("temp dir");
    write_files(
        folder.path(),
        &[
            (
                "a/start.html",
                b"<p><a href=\"./b.html#x\">same</a> <a href=\"../a/B.HTML\">case</a>",
            ),
            ("a/b.html", b"<p id=x>B"),
        ],
    );
    // Only a file system that ignores case finds `B.HTML`.
    let ignores_case = folder.path().join("a/B.HTML").exists();

    let book = read_publication(&folder.path().join("a/start.html")).expect("the book reads");

    let start = text_of(&book, "start.html");
    // `./b.html` names the file as it is, so it is left alone.
    assert!(start.contains(r#"href="./b.html#x""#), "{start}");
    if ignores_case {
        assert!(start.contains(r#"href="b.html">case"#), "{start}");
        assert_eq!(book.spine.len(), 2);
    } else {
        assert!(start.contains(r#"href="../a/B.HTML">case"#), "{start}");
    }
}

#[test]
fn documents_in_other_encodings_are_decoded() {
    let folder = tempfile::tempdir().expect("temp dir");
    write_files(
        folder.path(),
        &[(
            "old.htm",
            b"<html><head><meta charset=\"windows-1252\"></head><body><p>Caf\xe9 \x93quoted\x94",
        )],
    );

    let book = read_publication(&folder.path().join("old.htm")).expect("the book reads");

    let page = text_of(&book, "old.htm");
    assert!(
        page.contains("<p>Caf\u{e9} \u{201c}quoted\u{201d}</p>"),
        "{page}"
    );
    // Without a title, the book takes the file's name.
    assert_eq!(book.metadata.title.as_deref(), Some("old"));
}

#[test]
fn html_books_convert_to_epubs_with_the_same_files() {
    let (_folder, book) = read_book();
    let mut epub_bytes = Cursor::new(Vec::new());

    epub::write_publication_to(&book, &mut epub_bytes).expect("the EPUB is written");
    let again = epub::read_publication_from(epub_bytes.get_ref(), &ReadContext::now())
        .expect("the EPUB reads back");

    assert_eq!(again.spine, book.spine);
    for resource in &book.resources {
        let copy = again
            .resource(&resource.path)
            .unwrap_or_else(|| panic!("{} is carried", resource.path));
        assert_eq!(copy.data, resource.data, "{}", resource.path);
    }
}

#[test]
fn a_missing_first_document_is_an_error() {
    let folder = tempfile::tempdir().expect("temp dir");

    let result = read_publication(&folder.path().join("nothing.html"));

    assert!(matches!(result, Err(FormatError::Io(_))), "{result:?}");
}
