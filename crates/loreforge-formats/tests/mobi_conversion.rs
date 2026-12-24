//! KF8 books read into a `Publication`: an AZW3 and a joint MOBI that Calibre made from a
//! crafted EPUB with three chapters, a nested table of contents, a cross-chapter link, a cover
//! image used in the text, a style sheet and a guide.

#[path = "common/mobi.rs"]
mod mobi_builder;

use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::sync::LazyLock;

use loreforge_formats::convert::{Publication, TocLink};
use loreforge_formats::mobi::{read_publication, read_publication_from};
use loreforge_formats::{FormatError, ReadContext, epub};
use mobi_builder::{MobiSpec, build_kf8, build_mobi};
use regex::Regex;

/// A link or image reference in a page: the path relative to the page's folder, and the
/// fragment if there is one.
static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r##"(?:href|src)="\.\./([^"#]+)(?:#([^"]+))?""##).expect("the link pattern is valid")
});

/// The crafted book as Calibre wrote it in the format `extension` (`azw3` or `mobi`).
fn crafted(extension: &str) -> Publication {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("crafted.{extension}"));
    read_publication(&path).expect("the crafted book reads")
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
    let book = crafted("azw3");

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
    let book = crafted("azw3");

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
    let book = crafted("azw3");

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
    let book = crafted("azw3");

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

#[test]
fn azw3_links_are_rewritten_to_existing_resources() {
    let book = crafted("azw3");
    let mut links = 0;

    for page in book
        .resources
        .iter()
        .filter(|resource| resource.is_document())
    {
        let html = std::str::from_utf8(&page.data).expect("pages are UTF-8");
        assert!(!html.contains("kindle:"), "{}", page.path);
        for link in LINK.captures_iter(html) {
            links += 1;
            let target = &link[1];
            assert!(book.resource(target).is_some(), "{target}");
            if let Some(fragment) = link.get(2) {
                assert!(has_id(&book, target, fragment.as_str()), "{target}");
            }
        }
    }

    // Three pages each link two style sheets; the first also links the image and chapter three.
    assert_eq!(links, 8);
    assert!(
        text_of(&book, "text/part0000.xhtml").contains(r#"href="../text/part0002.xhtml#storm""#)
    );
    assert!(text_of(&book, "styles/flow0001.css").contains(".note"));
}

#[test]
fn joint_mobi_reads_its_kf8_part_like_the_azw3() {
    let azw3 = crafted("azw3");

    let mobi = crafted("mobi");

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
    let book = crafted("azw3");
    let mut epub_bytes = Cursor::new(Vec::new());

    epub::write_publication_to(&book, &mut epub_bytes).expect("the EPUB is written");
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
fn mobi6_only_books_are_unsupported() {
    let bytes = build_mobi(&MobiSpec::default());

    let result = read_publication_from(&bytes, &ReadContext::now());

    assert!(
        matches!(result, Err(FormatError::Unsupported { .. })),
        "{result:?}"
    );
}

#[test]
fn drm_protected_books_are_refused() {
    let mut bytes =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/crafted.azw3"))
            .expect("the fixture exists");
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
    let bytes =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/crafted.azw3"))
            .expect("the fixture exists");

    // Cut the file at many lengths and flip bytes across it: each read may fail or give a
    // partial book, but must return rather than panic.
    for length in (0..bytes.len()).step_by(61) {
        let _ = read_publication_from(&bytes[..length], &ReadContext::now());
    }
    for at in (0..bytes.len()).step_by(37) {
        let mut damaged = bytes.clone();
        damaged[at] ^= 0xa5;
        let _ = read_publication_from(&damaged, &ReadContext::now());
    }
    assert!(read_publication_from(b"not a book", &ReadContext::now()).is_err());
}

#[test]
fn a_damaged_flow_count_reads_only_the_flows_present() {
    let mut bytes =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/crafted.azw3"))
            .expect("the fixture exists");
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
