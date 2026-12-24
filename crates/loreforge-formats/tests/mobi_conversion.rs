//! MOBI books read into a `Publication`: an AZW3, a joint MOBI and an old MOBI 6 book that
//! Calibre made from a crafted EPUB with three chapters, a nested table of contents, a
//! cross-chapter link, a cover image used in the text, a style sheet and a guide; and books
//! built here, among them MOBI 6 books with HUFF/CDIC compressed text.

#[path = "common/mobi.rs"]
mod mobi_builder;

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use loreforge_formats::convert::{Publication, TocLink};
use loreforge_formats::mobi::{read_publication, read_publication_from};
use loreforge_formats::{FormatError, ReadContext, epub};
use mobi_builder::{MobiSpec, build_kf8, build_mobi, build_mobi6, mobi6_html};
use regex::Regex;

/// A link or image reference in a page: the path relative to the page's folder, and the
/// fragment if there is one.
static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r##"(?:href|src)="\.\./([^"#]+)(?:#([^"]+))?""##).expect("the link pattern is valid")
});

/// The crafted book as Calibre wrote it to the fixture `name`.
fn crafted(name: &str) -> Publication {
    read_publication(&fixture(name)).expect("the crafted book reads")
}

/// The path of the fixture `name`.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// A resource's text, which must be UTF-8.
fn text_of<'a>(book: &'a Publication, path: &str) -> &'a str {
    let resource = book.resource(path).expect("the resource exists");
    std::str::from_utf8(&resource.data).expect("the resource is UTF-8")
}

/// Whether the page at `path` has an element with the id `id`.
fn has_id(book: &Publication, path: &str, id: &str) -> bool {
    text_of(book, path).contains(&format!(r#"id="{id}""#))
}

/// The table of contents as (title, depth) pairs.
fn outline(toc: &[TocLink]) -> Vec<(&str, usize)> {
    toc.iter()
        .map(|link| (link.title.as_str(), link.depth))
        .collect()
}

#[test]
fn azw3_pages_follow_the_spine_with_their_text() {
    let book = crafted("crafted.azw3");

    let pages: Vec<&str> = book.spine.iter().map(|item| item.path.as_str()).collect();

    assert_eq!(
        pages,
        [
            "text/part0000.xhtml",
            "text/part0001.xhtml",
            "text/part0002.xhtml"
        ]
    );
    assert!(book.spine.iter().all(|item| item.linear));
    let one = text_of(&book, pages[0]);
    assert!(one.contains("Chapter One") && one.contains("The lamp was lit at dusk."));
    assert!(text_of(&book, pages[1]).contains("Ships passed in the night."));
    assert!(text_of(&book, pages[2]).contains("Waves broke on the rocks."));
}

#[test]
fn azw3_metadata_and_cover_are_read() {
    let book = crafted("crafted.azw3");

    let cover = book.cover.as_deref().expect("the book has a cover");

    assert_eq!(
        book.metadata.title.as_deref(),
        Some("The Lighthouse Keeper")
    );
    assert_eq!(book.metadata.authors, ["Ann Lee"]);
    assert_eq!(book.metadata.publisher.as_deref(), Some("LoreForge Tests"));
    let uid = book
        .unique_identifier
        .as_deref()
        .expect("Calibre stores a UUID");
    assert_eq!(uid.len(), 36);
    let image = book.resource(cover).expect("the cover is a resource");
    assert_eq!(image.media_type, "image/png");
    assert!(image.data.starts_with(b"\x89PNG"));
}

#[test]
fn azw3_table_of_contents_keeps_its_nesting_and_targets() {
    let book = crafted("crafted.azw3");

    assert_eq!(
        outline(&book.toc),
        [
            ("Chapter One", 0),
            ("Chapter Two", 0),
            ("A Calm Sea", 1),
            ("Chapter Three", 0),
            ("The Storm", 1)
        ]
    );
    for link in &book.toc {
        let fragment = link
            .fragment
            .as_deref()
            .expect("KF8 entries point into a page");
        assert!(has_id(&book, &link.path, fragment), "{link:?}");
    }
    let storm = &book.toc[4];
    assert_eq!(
        (storm.path.as_str(), storm.fragment.as_deref()),
        ("text/part0002.xhtml", Some("storm"))
    );
}

#[test]
fn azw3_guide_points_at_the_start() {
    let book = crafted("crafted.azw3");

    let start = book.guide.first().expect("the guide has an entry");

    assert_eq!(
        (start.kind.as_str(), start.title.as_str()),
        ("text", "Start")
    );
    assert!(has_id(
        &book,
        &start.path,
        start.fragment.as_deref().unwrap_or_default()
    ));
}

/// How many links and image references the pages of `book` have, checking that each leads to
/// a resource of the book (and an id in it), that no MOBI links are left and that every page is
/// well-formed XML.
fn checked_links(book: &Publication) -> usize {
    let mut links = 0;
    for page in book
        .resources
        .iter()
        .filter(|resource| resource.is_document())
    {
        let html = std::str::from_utf8(&page.data).expect("pages are UTF-8");
        assert_well_formed(html, &page.path);
        for leftover in ["kindle:", "filepos=", "recindex", "mbp:"] {
            assert!(!html.contains(leftover), "{leftover} in {}", page.path);
        }
        for link in LINK.captures_iter(html) {
            links += 1;
            let target = &link[1];
            assert!(book.resource(target).is_some(), "{target}");
            if let Some(fragment) = link.get(2) {
                assert!(has_id(book, target, fragment.as_str()), "{target}");
            }
        }
    }
    links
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
fn azw3_links_are_rewritten_to_existing_resources() {
    let book = crafted("crafted.azw3");

    let links = checked_links(&book);

    // Three pages each link two style sheets; the first also links the image and chapter three.
    assert_eq!(links, 8);
    assert!(
        text_of(&book, "text/part0000.xhtml").contains(r#"href="../text/part0002.xhtml#storm""#)
    );
    assert!(text_of(&book, "styles/flow0001.css").contains(".note"));
}

#[test]
fn joint_mobi_reads_its_kf8_part_like_the_azw3() {
    let azw3 = crafted("crafted.azw3");

    let mobi = crafted("crafted.mobi");

    assert_eq!(mobi.spine, azw3.spine);
    assert_eq!(mobi.toc, azw3.toc);
    assert_eq!(mobi.guide, azw3.guide);
    assert_eq!(mobi.metadata.title, azw3.metadata.title);
    let cover = mobi.cover.as_deref().expect("the joint MOBI has a cover");
    assert!(
        mobi.resource(cover)
            .is_some_and(|image| image.media_type.starts_with("image/"))
    );
}

#[test]
fn azw3_converts_to_an_epub_with_the_same_structure() {
    assert_epub_round_trip(&crafted("crafted.azw3"));
}

/// Fail unless `book`, written as an EPUB and read back, has the same spine, table of contents,
/// cover and resources.
fn assert_epub_round_trip(book: &Publication) {
    let mut epub_bytes = Cursor::new(Vec::new());

    epub::write_publication_to(book, &mut epub_bytes).expect("the EPUB is written");
    let again = epub::read_publication_from(epub_bytes.get_ref(), &ReadContext::now())
        .expect("the EPUB reads back");

    assert_eq!(again.spine, book.spine);
    assert_eq!(again.toc, book.toc);
    assert_eq!(again.cover, book.cover);
    let originals: HashMap<&str, &[u8]> = book
        .resources
        .iter()
        .map(|resource| (resource.path.as_str(), resource.data.as_slice()))
        .collect();
    for resource in &book.resources {
        let copy = again
            .resource(&resource.path)
            .expect("every resource is carried");
        assert_eq!(
            copy.data,
            originals[resource.path.as_str()],
            "{}",
            resource.path
        );
    }
}

#[test]
fn mobi6_pages_split_at_page_breaks_with_calibre_ids() {
    let book = crafted("crafted-mobi6.mobi");

    let pages: Vec<&str> = book.spine.iter().map(|item| item.path.as_str()).collect();

    // Three chapters and the table of contents page Calibre adds; the empty page after the
    // last break is merged into it.
    assert_eq!(
        pages,
        [
            "text/part0000.xhtml",
            "text/part0001.xhtml",
            "text/part0002.xhtml",
            "text/part0003.xhtml"
        ]
    );
    let first = text_of(&book, "text/part0000.xhtml");
    assert!(first.contains("The lamp was lit at dusk."), "{first}");
    assert!(first.contains(r#"<p id="filepos167""#), "{first}");
    // Spacing and fonts become styles.
    assert!(first.contains("margin-top: 1em"), "{first}");
    assert!(first.contains("font-size: xx-large"), "{first}");
    assert!(text_of(&book, "text/part0002.xhtml").contains("Waves broke on the rocks."));
}

#[test]
fn mobi6_metadata_cover_toc_and_guide_are_read() {
    let book = crafted("crafted-mobi6.mobi");

    assert_eq!(
        book.metadata.title.as_deref(),
        Some("The Lighthouse Keeper")
    );
    assert_eq!(book.metadata.authors, ["Ann Lee"]);
    let cover = book.resource(book.cover.as_deref().expect("a cover"));
    assert!(cover.is_some_and(|image| image.media_type == "image/jpeg"));
    // Calibre writes a MOBI 6 table of contents flat.
    assert_eq!(
        outline(&book.toc),
        [
            ("Chapter One", 0),
            ("Chapter Two", 0),
            ("A Calm Sea", 0),
            ("Chapter Three", 0),
            ("The Storm", 0)
        ]
    );
    for link in &book.toc {
        let fragment = link.fragment.as_deref().expect("entries lead to ids");
        assert!(has_id(&book, &link.path, fragment), "{link:?}");
    }
    let kinds: Vec<(&str, &str)> = book
        .guide
        .iter()
        .map(|reference| (reference.kind.as_str(), reference.path.as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("toc", "text/part0003.xhtml"),
            ("text", "text/part0000.xhtml")
        ]
    );
}

#[test]
fn mobi6_links_and_pictures_are_rewritten_to_existing_resources() {
    let book = crafted("crafted-mobi6.mobi");

    let links = checked_links(&book);

    // The picture and the link to the storm in chapter one, and five on the contents page.
    assert_eq!(links, 7);
    let first = text_of(&book, "text/part0000.xhtml");
    assert!(
        first.contains(r#"href="../text/part0002.xhtml#filepos993""#),
        "{first}"
    );
    assert!(
        first.contains(r#"src="../images/image0001.jpg""#),
        "{first}"
    );
}

#[test]
fn mobi6_converts_to_an_epub_with_the_same_structure() {
    assert_epub_round_trip(&crafted("crafted-mobi6.mobi"));
}

/// A book of three chapters (see [`mobi6_html`]), HUFF/CDIC compressed if `huff`, else stored.
fn built_mobi6(huff: bool) -> Publication {
    let picture = b"\xFF\xD8\xFF\xE0 not really a JPEG".to_vec();
    let bytes = build_mobi6(mobi6_html(3, 20).as_bytes(), &[picture], huff);
    read_publication_from(&bytes, &ReadContext::now()).expect("the built book reads")
}

#[test]
fn built_mobi6_books_take_their_toc_from_the_contents_page() {
    let book = built_mobi6(false);

    assert_eq!(book.spine.len(), 4);
    assert_eq!(book.metadata.authors, ["Ann Lee"]);
    assert_eq!(
        outline(&book.toc),
        [("Chapter 0", 0), ("Chapter 1", 0), ("Chapter 2", 0)]
    );
    for (number, link) in book.toc.iter().enumerate() {
        assert_eq!(link.path, format!("text/part{number:04}.xhtml"));
        assert!(has_id(
            &book,
            &link.path,
            link.fragment.as_deref().unwrap_or_default()
        ));
    }
    // Three pictures, the link to chapter 2 and three on the contents page.
    assert_eq!(checked_links(&book), 7);
    let first = text_of(&book, "text/part0000.xhtml");
    assert!(first.contains("text-indent: 1.5em"), "{first}");
    assert!(
        first.contains(r#"style="vertical-align: middle""#),
        "{first}"
    );
    assert_eq!(book.cover.as_deref(), Some("images/image0001.jpg"));
}

#[test]
fn huff_cdic_books_read_like_stored_ones() {
    assert_eq!(built_mobi6(true), built_mobi6(false));
}

#[test]
fn unknown_text_compression_is_unsupported() {
    let mut bytes = build_mobi(&MobiSpec::default());
    let record0 = u32::from_be_bytes(bytes[78..82].try_into().expect("four bytes")) as usize;
    bytes[record0..record0 + 2].copy_from_slice(&99u16.to_be_bytes());

    let result = read_publication_from(&bytes, &ReadContext::now());

    assert!(
        matches!(result, Err(FormatError::Unsupported { .. })),
        "{result:?}"
    );
}

#[test]
fn drm_protected_books_are_refused() {
    let mut bytes = std::fs::read(fixture("crafted.azw3")).expect("the fixture exists");
    // The first record's offset is the first entry of the record list at byte 78; its
    // encryption type is the big-endian u16 at byte 12 of that record.
    let record0 = u32::from_be_bytes(bytes[78..82].try_into().expect("four bytes")) as usize;
    bytes[record0 + 12..record0 + 14].copy_from_slice(&2u16.to_be_bytes());

    let result = read_publication_from(&bytes, &ReadContext::now());

    assert!(
        matches!(result, Err(FormatError::Encrypted { .. })),
        "{result:?}"
    );
}

#[test]
fn damaged_books_fail_without_panicking() {
    let picture = b"\xFF\xD8\xFF\xE0 not really a JPEG".to_vec();
    let books = [
        std::fs::read(fixture("crafted.azw3")).expect("the fixture exists"),
        std::fs::read(fixture("crafted-mobi6.mobi")).expect("the fixture exists"),
        build_mobi6(mobi6_html(3, 20).as_bytes(), &[picture], true),
    ];

    // Cut each file at many lengths and flip bytes across it: each read may fail or give a
    // partial book, but must return rather than panic.
    for bytes in books {
        for length in (0..bytes.len()).step_by(61) {
            let _ = read_publication_from(&bytes[..length], &ReadContext::now());
        }
        for at in (0..bytes.len()).step_by(37) {
            let mut damaged = bytes.clone();
            damaged[at] ^= 0xa5;
            let _ = read_publication_from(&damaged, &ReadContext::now());
        }
    }
    assert!(read_publication_from(b"not a book", &ReadContext::now()).is_err());
}

#[test]
fn a_damaged_flow_count_reads_only_the_flows_present() {
    let mut bytes = std::fs::read(fixture("crafted.azw3")).expect("the fixture exists");
    let fdst = bytes
        .windows(4)
        .position(|window| window == b"FDST")
        .expect("the book has an FDST record");
    // The flow count follows the tag and the table offset.
    bytes[fdst + 8..fdst + 12].copy_from_slice(&u32::MAX.to_be_bytes());

    let book = read_publication_from(&bytes, &ReadContext::now()).expect("the book still reads");

    assert_eq!(book.spine.len(), 3);
    assert!(book.resource("styles/flow0001.css").is_some());
}

#[test]
fn built_books_splice_fragments_and_link_each_chapter_to_the_next() {
    let bytes = build_kf8(4, 3, b"\xFF\xD8\xFF\xE0 not really a JPEG".to_vec());

    let book = read_publication_from(&bytes, &ReadContext::now()).expect("the built book reads");

    assert_eq!(book.spine.len(), 4);
    assert_eq!(book.metadata.authors, ["Ann Lee"]);
    let titles: Vec<&str> = book.toc.iter().map(|link| link.title.as_str()).collect();
    assert_eq!(titles, ["Chapter 0", "Chapter 1", "Chapter 2", "Chapter 3"]);
    for (number, item) in book.spine.iter().enumerate() {
        let page = text_of(&book, &item.path);
        let next = &book.toc[(number + 1) % 4];
        assert!(
            page.contains(&format!("<h2>Chapter {number}</h2>")),
            "{page}"
        );
        assert!(page.contains(r#"href="../styles/flow0001.css""#), "{page}");
        let fragment = next.fragment.as_deref().expect("chapters start at an id");
        assert!(
            page.contains(&format!(r#"href="../{}#{fragment}""#, next.path)),
            "{page}"
        );
        assert!(has_id(&book, &next.path, fragment));
    }
}
