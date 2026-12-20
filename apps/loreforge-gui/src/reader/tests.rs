//! Tests for the reader window, driving it with `egui_kittest` (which draws extra viewports as
//! windows inside the test's own) and a small EPUB written to a temporary folder.

use std::fmt::Write as _;
use std::io::Write;
use std::time::{Duration, Instant};

use eframe::egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use zip::write::SimpleFileOptions;

use loreforge_core::library::calibre::HighlightColour;

use super::*;
use crate::theme::Theme;

/// Write an EPUB at `path` with one chapter per entry of `chapters`, each `<body>` given as HTML,
/// and a navigation document listing them as "Chapter 1", "Chapter 2"... A chapter holding an
/// element with the id `deep` gets an entry "Deep" below its own, leading there.
pub fn write_epub(path: &std::path::Path, chapters: &[&str]) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).expect("create the EPUB"));
    let options = SimpleFileOptions::default();
    let mut add = |name: &str, text: &str| {
        zip.start_file(name, options).expect("start an entry");
        zip.write_all(text.as_bytes()).expect("write an entry");
    };
    add("mimetype", "application/epub+zip");
    add(
        "META-INF/container.xml",
        r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
            <rootfiles><rootfile full-path="content.opf"
            media-type="application/oebps-package+xml"/></rootfiles></container>"#,
    );
    // `write!` appends to the strings in place, with no string per chapter.
    let (mut items, mut spine) = (String::new(), String::new());
    let mut nav = String::new();
    for (index, body) in chapters.iter().enumerate() {
        let number = index + 1;
        let deep = if body.contains(r#"id="deep""#) {
            format!(r#"<ol><li><a href="c{index}.xhtml#deep">Deep</a></li></ol>"#)
        } else {
            String::new()
        };
        write!(
            nav,
            r#"<li><a href="c{index}.xhtml">Chapter {number}</a>{deep}</li>"#
        )
        .expect("writing to a String cannot fail");
        write!(
            items,
            r#"<item id="c{index}" href="c{index}.xhtml" media-type="application/xhtml+xml"/>"#
        )
        .expect("writing to a String cannot fail");
        write!(spine, r#"<itemref idref="c{index}"/>"#).expect("writing to a String cannot fail");
    }
    add(
        "content.opf",
        &format!(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
            <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>T</dc:title>
            </metadata><manifest>{items}<item id="nav" href="nav.xhtml" properties="nav"
            media-type="application/xhtml+xml"/></manifest><spine>{spine}</spine></package>"#
        ),
    );
    add(
        "nav.xhtml",
        &format!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
            <body><nav epub:type="toc"><ol>{nav}</ol></nav></body></html>"#
        ),
    );
    for (index, body) in chapters.iter().enumerate() {
        add(
            &format!("c{index}.xhtml"),
            &format!(
                r#"<html xmlns="http://www.w3.org/1999/xhtml"><body style="margin:0">{body}</body></html>"#
            ),
        );
    }
    zip.finish().expect("finish the EPUB");
}

/// A chapter 3000 CSS pixels tall.
const TALL: &str = r#"<div style="height:3000px"></div>"#;
/// A chapter shorter than any window.
pub const SHORT: &str = "<p>Short</p>";

/// A harness showing a reader for an EPUB of `chapters`, in `theme`.
fn harness(chapters: &[&str], theme: Theme) -> (tempfile::TempDir, Harness<'static, Reader>) {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let path = folder.path().join("book.epub");
    write_epub(&path, chapters);
    (folder, harness_for(path, theme, None))
}

/// A harness showing a reader for the book at `path`, in `theme`, 800 by 900 points, keeping
/// bookmarks in `annotations`.
fn harness_for(
    path: PathBuf,
    theme: Theme,
    annotations: Option<Annotations>,
) -> Harness<'static, Reader> {
    // The harness makes its own context, so the worker wakes this one instead; `settle` draws
    // frames until the page arrives, so nothing waits on the wake-up.
    let ctx = egui::Context::default();
    let reader = Reader::open(path, "A Book", annotations, ReaderSettings::default(), &ctx)
        .expect("start the reader");
    Harness::builder()
        .with_size(vec2(800.0, 900.0))
        .build_ui_state(
            move |ui, reader: &mut Reader| {
                theme.apply(ui.ctx());
                reader.show(ui.ctx());
            },
            reader,
        )
}

/// Write a CBZ at `path` with a grey PNG page of each `(width, height)` of `pages`.
fn write_cbz(path: &std::path::Path, pages: &[(u32, u32)]) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).expect("create the CBZ"));
    for (index, &(width, height)) in pages.iter().enumerate() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(width, height, image::Rgb([128, 128, 128]))
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("encode a page");
        zip.start_file(format!("page{index}.png"), SimpleFileOptions::default())
            .expect("start a page");
        zip.write_all(png.get_ref()).expect("write a page");
    }
    zip.finish().expect("finish the CBZ");
}

/// Step `harness` until the latest view asked for is drawn, failing after a few seconds.
fn settle(harness: &mut Harness<'_, Reader>) {
    let start = Instant::now();
    loop {
        harness.step();
        let reader = harness.state();
        let drawn = reader.error.is_some()
            || reader.shown().is_some_and(|shown| {
                reader.requested.as_ref().is_some_and(|view| {
                    shown.section == view.section
                        && shown.window == view.window
                        && shown.style == view.style
                        && match view.scroll {
                            Scroll::Offset(offset) => {
                                shown.scroll
                                    == offset.min(shown.height.saturating_sub(shown.window.height))
                            }
                            // Settled into an offset once drawn.
                            Scroll::End
                            | Scroll::Fragment(_)
                            | Scroll::Fraction(_)
                            | Scroll::Match { .. }
                            | Scroll::Place(_) => false,
                        }
                })
            });
        if drawn {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the reader never drew the view"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The reader's (chapter, scroll offset in device pixels) as last drawn.
fn drawn(harness: &Harness<'_, Reader>) -> (usize, u32) {
    let shown = harness.state().shown().expect("a page was drawn");
    (shown.section, shown.scroll)
}

/// Press `key` in the reader's window and wait for the result.
fn press(harness: &mut Harness<'_, Reader>, key: Key) {
    harness.key_press(key);
    settle(harness);
}

#[test]
fn the_first_chapter_opens_at_the_top() {
    let (_folder, mut harness) = harness(&[TALL, SHORT], Theme::Dark);

    settle(&mut harness);

    assert_eq!(harness.state().sections, Some((2, Layout::Flowing)));
    assert_eq!(drawn(&harness), (0, 0));
    harness.get_by_label("Chapter 1 of 2");
    harness.get_by_label("Book page");
}

#[test]
fn page_down_scrolls_and_crosses_into_the_next_chapter() {
    let (_folder, mut harness) = harness(&[TALL, SHORT], Theme::Dark);
    settle(&mut harness);

    press(&mut harness, Key::PageDown);
    let (chapter, scroll) = drawn(&harness);
    assert_eq!(chapter, 0);
    assert!(scroll > 0, "the page moved down");

    press(&mut harness, Key::End);
    let (_, bottom) = drawn(&harness);
    let shown = harness.state().shown().expect("drawn");
    assert_eq!(
        bottom,
        shown.height - shown.window.height,
        "End shows the chapter's end"
    );

    press(&mut harness, Key::PageDown);
    assert_eq!(
        drawn(&harness),
        (1, 0),
        "a page turn at the end opens the next chapter"
    );

    press(&mut harness, Key::PageUp);
    assert_eq!(
        drawn(&harness),
        (0, bottom),
        "a page turn at the top goes back to the previous chapter's end"
    );
}

#[test]
fn the_table_of_contents_leads_to_its_entries() {
    let deep = r#"<div style="height:1500px"></div><p id="deep" style="margin:0">Deep</p>
        <div style="height:1500px"></div>"#;
    let (_folder, mut harness) = harness(&[SHORT, deep], Theme::Dark);
    settle(&mut harness);
    assert_eq!(harness.state().contents.len(), 3);

    harness.get_by_label("Contents").click();
    harness.step();
    harness.get_by_label("Deep").click();
    settle(&mut harness);

    let shown = harness.state().shown().expect("drawn");
    assert_eq!(
        drawn(&harness),
        (1, 1500),
        "the reader scrolls to the anchor"
    );
    assert_eq!(
        harness.state().scroll,
        Scroll::Offset(shown.scroll),
        "settled into an offset"
    );

    harness.get_by_label("Chapter 1").click();
    settle(&mut harness);
    assert_eq!(drawn(&harness), (0, 0));
}

#[test]
fn search_lists_matches_and_leads_to_them() {
    let deep = r#"<div style="height:1500px"></div><p id="deep" style="margin:0">Find the
        needle here</p><div style="height:1500px"></div>"#;
    let (_folder, mut harness) = harness(&[SHORT, deep], Theme::Dark);
    settle(&mut harness);

    "Needle".clone_into(&mut harness.state_mut().search_query);
    harness.get_by_label("Find").click();
    let start = Instant::now();
    while harness
        .state()
        .search
        .as_ref()
        .is_none_or(|search| search.hits.is_none())
    {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the search never finished"
        );
        std::thread::sleep(Duration::from_millis(5));
        harness.step();
    }
    harness.step();

    harness.get_by_label("1 match for \"Needle\"");
    harness.get_by_label("Find the needle here").click();
    settle(&mut harness);
    assert_eq!(
        drawn(&harness),
        (1, 1500),
        "the reader scrolls to the match"
    );

    harness.get_by_label("Close results").click();
    harness.step();
    assert!(harness.state().search.is_none());
}

#[test]
fn chapter_buttons_and_arrow_keys_move_between_chapters() {
    let (_folder, mut harness) = harness(&[SHORT, SHORT, SHORT], Theme::Dark);
    settle(&mut harness);

    harness.get_by_label("Next chapter").click();
    settle(&mut harness);
    assert_eq!(drawn(&harness).0, 1);

    press(&mut harness, Key::ArrowRight);
    assert_eq!(drawn(&harness).0, 2);
    press(&mut harness, Key::ArrowRight);
    assert_eq!(drawn(&harness).0, 2, "there is no chapter after the last");

    press(&mut harness, Key::ArrowLeft);
    assert_eq!(drawn(&harness).0, 1);
    harness.get_by_label("Previous chapter").click();
    settle(&mut harness);
    assert_eq!(drawn(&harness).0, 0);
}

#[test]
fn larger_text_lays_the_chapter_out_taller() {
    let (_folder, mut harness) = harness(&[TALL], Theme::Dark);
    settle(&mut harness);
    let before = harness.state().shown().expect("drawn").height;

    harness.get_by_label("Larger text").click();
    settle(&mut harness);

    let after = harness.state().shown().expect("drawn").height;
    assert!(after > before, "{after} > {before}");
}

#[test]
fn the_appearance_menu_restyles_the_page() {
    let (_folder, mut harness) = harness(&[&lined_chapter(100)], Theme::Dark);
    settle(&mut harness);
    let before = harness.state().shown().expect("drawn").height;

    harness.get_by_label("Appearance").click();
    harness.step();
    harness.step();
    harness.get_by_label("Line spacing").click();
    harness.step();
    harness.step();
    harness.get_by_label("2").click();
    harness.step();
    harness.step();
    settle(&mut harness);

    // Lines of 16-pixel text 20 pixels apart become 32 apart.
    let after = harness.state().shown().expect("drawn").height;
    assert!(after > before + 100 * 10, "{after} after {before}");
    assert_eq!(harness.state().settings().line_spacing, Some(2.0));
    harness.get_by_label("Appearance").click();
    harness.step();
    harness.step();
    harness.get_by_label("Page colours").click();
    harness.step();
    harness.step();
    harness.get_by_label("Sepia").click();
    harness.step();
    harness.step();
    assert_eq!(
        harness
            .state()
            .requested
            .as_ref()
            .map(|view| view.style.colours),
        Some(settings::PageColours::Sepia.colours())
    );
}

#[test]
fn a_book_that_cannot_be_opened_says_why() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let ctx = egui::Context::default();
    let reader = Reader::open(
        folder.path().join("missing.epub"),
        "Missing",
        None,
        ReaderSettings::default(),
        &ctx,
    )
    .expect("start");
    let mut harness = Harness::builder()
        .with_size(vec2(600.0, 400.0))
        .build_ui_state(|ui, reader: &mut Reader| reader.show(ui.ctx()), reader);

    settle(&mut harness);

    assert!(harness.state().error.is_some());
}

#[test]
fn close_shuts_the_window() {
    let (_folder, mut harness) = harness(&[SHORT], Theme::Dark);
    settle(&mut harness);

    harness.get_by_label("Close").click();
    harness.step();

    assert!(!harness.state().is_open());
}

#[test]
fn the_reader_draws_in_every_theme() {
    for theme in Theme::ALL {
        let (_folder, mut harness) = harness(&[SHORT], theme);
        settle(&mut harness);
        assert_eq!(drawn(&harness), (0, 0), "{theme:?}");
    }
}

#[test]
fn comic_pages_are_drawn_to_the_windows_width_and_turned() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let path = folder.path().join("issue.cbz");
    // A tall page, then a wide one.
    write_cbz(&path, &[(100, 300), (200, 50)]);
    let mut harness = harness_for(path, Theme::Dark, None);
    settle(&mut harness);

    assert_eq!(harness.state().sections, Some((2, Layout::Fixed)));
    harness.get_by_label("Page 1 of 2");
    assert!(
        harness.query_by_label("Larger text").is_none(),
        "fixed pages have no text size"
    );
    let shown = harness.state().shown().expect("drawn");
    assert_eq!(
        shown.height,
        shown.window.width * 3,
        "the page keeps its shape"
    );

    press(&mut harness, Key::End);
    press(&mut harness, Key::PageDown);
    assert_eq!(
        drawn(&harness),
        (1, 0),
        "a page turn at the end shows the next page"
    );
    let shown = harness.state().shown().expect("drawn");
    // A quarter of the width, rounded to the nearest pixel.
    assert_eq!(shown.height, (shown.window.width + 2) / 4);
    assert_eq!(
        picture_height(&harness),
        shown.height,
        "a short page is drawn only as tall as it is"
    );
}

/// A library with an identity, so its LoreForge data is kept in a file, and that data's folder.
struct Store {
    /// The library's folder.
    library: tempfile::TempDir,
    /// The folder of LoreForge's data for it.
    data: tempfile::TempDir,
}

impl Store {
    /// A new library and data folder.
    fn new() -> Self {
        let library = crate::library::tests::library_with(&[]);
        rusqlite::Connection::open(library.path().join("metadata.db"))
            .and_then(|database| {
                database.execute(
                    "INSERT INTO library_id(uuid) VALUES ('0e5c2b7e-7d0c-4bb0-9a3b-5d1f3a2c4e6f')",
                    [],
                )
            })
            .expect("give the library an identity");
        let data = tempfile::tempdir().expect("a temporary folder");
        Self { library, data }
    }

    /// The EPUB bookmarks of the library's book 1.
    fn annotations(&self) -> Annotations {
        loreforge_core::library::calibre::CalibreLibrary::open(
            self.library.path(),
            loreforge_core::library::calibre::OpenMode::ReadWrite,
        )
        .expect("open the library")
        .with_data_dir(self.data.path())
        .annotations(loreforge_core::library::ids::BookId::new(1), "EPUB")
        .expect("open the bookmarks")
    }
}

/// A chapter of `lines` lines of text 20 CSS pixels apart, "line 1" to "line `lines`".
fn lined_chapter(lines: usize) -> String {
    let text: Vec<String> = (1..=lines).map(|line| format!("line {line}")).collect();
    format!(
        r#"<p style="margin:0; line-height:20px">{}</p>"#,
        text.join("<br/>")
    )
}

/// Step `harness` until `done` holds of its reader, failing after a few seconds.
fn wait_for(harness: &mut Harness<'_, Reader>, done: impl Fn(&Reader) -> bool) {
    let start = Instant::now();
    while !done(harness.state()) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the reader never got there"
        );
        std::thread::sleep(Duration::from_millis(5));
        harness.step();
    }
    harness.step();
}

#[test]
fn a_bookmark_is_saved_where_the_reader_is_and_leads_back() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let path = folder.path().join("book.epub");
    write_epub(&path, &[&lined_chapter(200), SHORT]);
    let store = Store::new();
    let mut harness = harness_for(path.clone(), Theme::Dark, Some(store.annotations()));
    settle(&mut harness);
    press(&mut harness, Key::PageDown);
    let (_, scroll) = drawn(&harness);

    harness.get_by_label("Bookmarks").click();
    harness.step();
    harness.get_by_label("Add bookmark").click();
    wait_for(&mut harness, |reader| !reader.bookmarks.is_empty());

    let bookmark = harness.state().bookmarks[0].clone();
    // The first line at least half shown names the bookmark, and it is found again.
    let line = (scroll + 10) / 20 + 1;
    assert_eq!(bookmark.title, format!("line {line}"));
    press(&mut harness, Key::ArrowRight);
    assert_eq!(drawn(&harness).0, 1);
    harness.get_by_label(&bookmark.title).click();
    settle(&mut harness);
    assert_eq!(drawn(&harness), (0, (line - 1) * 20), "the top of its line");

    drop(harness);
    let mut reopened = harness_for(path, Theme::Dark, Some(store.annotations()));
    settle(&mut reopened);
    assert_eq!(
        reopened.state().bookmarks,
        [bookmark],
        "kept between sessions"
    );
}

#[test]
fn the_book_reopens_where_reading_stopped_and_says_how_far_through_it_is() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let path = folder.path().join("book.epub");
    write_epub(&path, &[&lined_chapter(200), SHORT]);
    let store = Store::new();
    let mut harness = harness_for(path.clone(), Theme::Dark, Some(store.annotations()));
    settle(&mut harness);
    press(&mut harness, Key::PageDown);
    let (_, scroll) = drawn(&harness);
    let fraction = harness.state().fraction_read().expect("the book is open");
    harness.get_by_label(&format!("{:.0}%", fraction * 100.0));

    let (book, kept) = harness
        .state_mut()
        .finish()
        .expect("where reading stopped is kept");

    assert_eq!(book, loreforge_core::library::ids::BookId::new(1));
    assert!(0.0 < kept && kept < 1.0, "part way through: {kept}");
    let saved = store
        .annotations()
        .reading_position()
        .expect("read the position")
        .expect("a position is saved");
    assert_eq!(saved.section, 0);
    assert!((saved.progress - kept).abs() < 1e-6);
    drop(harness);
    let mut reopened = harness_for(path, Theme::Dark, Some(store.annotations()));
    settle(&mut reopened);
    let line = (scroll + 10) / 20 + 1;
    assert_eq!(
        drawn(&reopened),
        (0, (line - 1) * 20),
        "the top of the line read"
    );
}

#[test]
fn a_bookmark_on_a_comic_page_keeps_how_far_down_it_is() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let path = folder.path().join("issue.cbz");
    write_cbz(&path, &[(100, 400), (100, 400)]);
    let store = Store::new();
    let mut harness = harness_for(path, Theme::Dark, Some(store.annotations()));
    settle(&mut harness);
    press(&mut harness, Key::PageDown);
    let (_, scroll) = drawn(&harness);
    assert!(scroll > 0, "the page moved down");

    harness.get_by_label("Bookmarks").click();
    harness.step();
    harness.get_by_label("Add bookmark").click();
    wait_for(&mut harness, |reader| !reader.bookmarks.is_empty());
    let bookmark = harness.state().bookmarks[0].clone();
    assert_eq!(bookmark.title, "Page 1");
    assert!(bookmark.anchor.starts_with('@'), "{}", bookmark.anchor);

    press(&mut harness, Key::ArrowRight);
    harness.get_by_label("Page 1").click();
    settle(&mut harness);
    let (page, back) = drawn(&harness);
    assert_eq!(page, 0);
    assert!(back.abs_diff(scroll) <= 1, "{back} near {scroll}");
}

#[test]
fn bookmarks_are_renamed_and_removed() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let path = folder.path().join("book.epub");
    write_epub(&path, &[SHORT]);
    let store = Store::new();
    let annotations = store.annotations();
    annotations
        .add_bookmark(0, "", "Old name")
        .expect("save a bookmark");
    let mut harness = harness_for(path, Theme::Dark, Some(annotations));
    settle(&mut harness);
    harness.get_by_label("Bookmarks").click();
    harness.step();

    harness.get_by_label("Rename").click();
    // The click is handled in one frame and the field shown in the next.
    harness.step();
    harness.step();
    if let Some(renaming) = &mut harness.state_mut().renaming {
        "New name".clone_into(&mut renaming.name);
    }
    harness.get_by_label("Save").click();
    harness.step();
    harness.step();
    let titles = |store: &Store| -> Vec<String> {
        let bookmarks = store.annotations().bookmarks().expect("read the bookmarks");
        bookmarks
            .into_iter()
            .map(|bookmark| bookmark.title)
            .collect()
    };
    assert_eq!(titles(&store), ["New name"]);
    harness.get_by_label("New name");

    harness.get_by_label("Remove").click();
    harness.step();
    harness.step();
    assert_eq!(titles(&store), Vec::<String>::new());
    harness.get_by_label("No bookmarks yet.");
}

/// Drag the pointer over the page of `harness` from `from` to `to`, points from the page's top
/// left, and wait until the worker has chosen the text.
fn drag_over_page(harness: &mut Harness<'_, Reader>, from: egui::Vec2, to: egui::Vec2) {
    let page = harness.get_by_label("Book page").rect().min;
    harness.hover_at(page + from);
    harness.step();
    harness.drag_at(page + from);
    harness.step();
    harness.hover_at(page + (from + to) / 2.0);
    harness.step();
    harness.hover_at(page + to);
    harness.step();
    harness.drop_at(page + to);
    wait_for(harness, |reader| reader.chosen.is_some());
}

#[test]
fn dragging_over_text_highlights_it_and_a_note_can_be_written() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let path = folder.path().join("book.epub");
    write_epub(&path, &[&lined_chapter(40)]);
    let store = Store::new();
    let mut harness = harness_for(path, Theme::Dark, Some(store.annotations()));
    settle(&mut harness);

    // From the start of line 3 to the end of line 4.
    drag_over_page(&mut harness, vec2(0.0, 50.0), vec2(300.0, 70.0));
    let text = harness
        .state()
        .chosen
        .as_ref()
        .expect("chosen")
        .selection
        .text
        .clone();
    assert!(
        text.starts_with("line 3") && text.ends_with("line 4"),
        "{text:?}"
    );
    harness.get_by_label("Green").click();
    harness.step();
    wait_for(&mut harness, |reader| {
        reader
            .page
            .as_ref()
            .is_some_and(|page| page.marks.len() == 2)
    });

    let saved = store
        .annotations()
        .highlights()
        .expect("read the highlights");
    assert_eq!(saved.len(), 1);
    assert_eq!(
        (saved[0].text.as_str(), saved[0].colour),
        (text.as_str(), HighlightColour::Green)
    );
    assert!(
        harness.state().chosen.is_none(),
        "the choice became the highlight"
    );

    // Clicking the highlight opens its note.
    let page = harness.get_by_label("Book page").rect().min;
    harness.drag_at(page + vec2(5.0, 50.0));
    harness.step();
    harness.drop_at(page + vec2(5.0, 50.0));
    harness.step();
    harness.step();
    assert_eq!(harness.state().side, Some(Side::Highlights));
    if let Some(editing) = &mut harness.state_mut().editing {
        "A note".clone_into(&mut editing.note);
    }
    harness.get_by_label("Save").click();
    harness.step();
    harness.step();
    let note = |store: &Store| -> Vec<String> {
        let highlights = store
            .annotations()
            .highlights()
            .expect("read the highlights");
        highlights
            .into_iter()
            .map(|highlight| highlight.note)
            .collect()
    };
    assert_eq!(note(&store), ["A note"]);
    harness.get_by_label("A note");

    harness.get_by_label("Remove").click();
    harness.step();
    wait_for(&mut harness, |reader| {
        reader
            .page
            .as_ref()
            .is_some_and(|page| page.marks.is_empty())
    });
    assert_eq!(note(&store), Vec::<String>::new());
}

#[test]
fn escape_lets_go_of_the_text_chosen() {
    let (_folder, mut harness) = harness(&[&lined_chapter(10)], Theme::Dark);
    settle(&mut harness);
    drag_over_page(&mut harness, vec2(0.0, 10.0), vec2(300.0, 30.0));

    harness.key_press(Key::Escape);
    harness.step();

    assert!(harness.state().chosen.is_none());
}

#[test]
fn without_somewhere_to_keep_them_bookmarks_are_unavailable() {
    let (_folder, mut harness) = harness(&[SHORT], Theme::Dark);
    settle(&mut harness);

    assert!(
        harness
            .get_by_label("Bookmarks")
            .accesskit_node()
            .is_disabled()
    );
}

/// The height in pixels of the picture shown.
fn picture_height(harness: &Harness<'_, Reader>) -> u32 {
    let page = harness.state().page.as_ref().expect("drawn");
    u32::try_from(page.texture.resolution()[1]).expect("a picture's height fits in u32")
}

#[test]
fn windows_are_sized_in_device_pixels() {
    let window = window_for(
        Rect::from_min_size(pos2(0.0, 0.0), vec2(100.5, 50.0)),
        2.0,
        1.5,
    );

    assert_eq!(
        window,
        Window {
            width: 201,
            height: 100,
            scale: 3.0
        }
    );
}

/// A voice that notes what it is asked to say; while `hold` is set, it keeps speaking each
/// sentence until `busy` is cleared.
#[derive(Debug, Default, Clone)]
struct StandInVoice {
    /// What it was asked to say, in order. (`Rc<RefCell<..>>` is a shared, changeable value,
    /// so the test keeps a handle on what the reader's copy notes.)
    said: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    /// Whether each sentence keeps it speaking.
    hold: std::rc::Rc<std::cell::Cell<bool>>,
    /// Whether it is speaking.
    busy: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Voice for StandInVoice {
    fn speak(&mut self, text: &str) -> Result<(), String> {
        self.said.borrow_mut().push(text.to_owned());
        self.busy.set(self.hold.get());
        Ok(())
    }

    fn is_speaking(&self) -> bool {
        self.busy.get()
    }

    fn stop(&mut self) {
        self.busy.set(false);
    }
}

/// Whether the reader's page outlines the sentence being read.
fn outlines_spoken(reader: &Reader) -> bool {
    reader.page.as_ref().is_some_and(|page| {
        page.marks
            .iter()
            .any(|(id, _)| *id == worker::Outline::Spoken)
    })
}

#[test]
fn reading_aloud_speaks_and_outlines_each_sentence_into_the_next_chapter() {
    let (_folder, mut harness) = harness(
        &["<p>One. Two.</p>", "<h1>Next</h1><p>Three.</p>"],
        Theme::Dark,
    );
    settle(&mut harness);
    let voice = StandInVoice::default();
    voice.hold.set(true);
    harness.state_mut().voice = Some(Box::new(voice.clone()));

    harness.get_by_label("Read aloud").click();
    wait_for(&mut harness, outlines_spoken);

    assert_eq!(*voice.said.borrow(), ["One."]);
    harness.get_by_label("Stop reading");
    voice.hold.set(false);
    voice.busy.set(false);
    wait_for(&mut harness, |reader| !reader.reading_aloud());
    assert_eq!(*voice.said.borrow(), ["One.", "Two.", "Next", "Three."]);
    assert_eq!(drawn(&harness).0, 1, "the next chapter is shown");
    wait_for(&mut harness, |reader| !outlines_spoken(reader));
}

#[test]
fn stopping_silences_the_voice_and_starting_again_begins_at_the_view() {
    let (_folder, mut harness) = harness(&["<p>One. Two. Three.</p>"], Theme::Dark);
    settle(&mut harness);
    let voice = StandInVoice::default();
    voice.hold.set(true);
    harness.state_mut().voice = Some(Box::new(voice.clone()));
    harness.get_by_label("Read aloud").click();
    wait_for(&mut harness, outlines_spoken);

    harness.get_by_label("Stop reading").click();
    harness.step();
    harness.step();

    assert!(!voice.busy.get(), "the voice is silenced");
    assert!(!harness.state().reading_aloud());
    harness.get_by_label("Read aloud").click();
    let said = voice.said.clone();
    wait_for(&mut harness, move |_| said.borrow().len() == 2);
    assert_eq!(*voice.said.borrow(), ["One.", "One."]);
}

/// Write a two-page PDF at `path`: "Hello world" in 24-point Helvetica near the top of the first
/// page (US Letter), and "Find the needle here" near the foot of the second, which is very tall.
fn write_pdf(path: &std::path::Path) {
    let page = |height: u32, content: &str| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 {height}] /Contents {content} 0 R \
             /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> \
             >> >> >>"
        )
    };
    let stream = |text: &str| format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len());
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_owned(),
        page(792, "5"),
        page(3000, "6"),
        stream("BT /F1 24 Tf 72 700 Td (Hello world) Tj ET"),
        stream("BT /F1 24 Tf 72 100 Td (Find the needle here) Tj ET"),
    ];
    std::fs::write(path, super::pdf_builder::pdf_from_objects(&objects)).expect("write the PDF");
}

#[test]
fn a_pdf_is_searched_and_its_matches_lead_to_their_page() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let path = folder.path().join("book.pdf");
    write_pdf(&path);
    let mut harness = harness_for(path, Theme::Dark, None);
    settle(&mut harness);

    "NEEDLE".clone_into(&mut harness.state_mut().search_query);
    harness.get_by_label("Find").click();
    wait_for(&mut harness, |reader| {
        reader
            .search
            .as_ref()
            .is_some_and(|search| search.hits.is_some())
    });
    harness.get_by_label("1 match for \"NEEDLE\"");
    harness.get_by_label("Find the needle here").click();
    settle(&mut harness);

    let (page, scroll) = drawn(&harness);
    assert_eq!(page, 1);
    let shown = harness.state().shown().expect("drawn");
    assert_eq!(
        scroll,
        shown.height - shown.window.height,
        "the match is at the foot of the page"
    );
}

#[test]
fn text_on_a_pdf_page_is_chosen_and_highlighted() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let path = folder.path().join("book.pdf");
    write_pdf(&path);
    let store = Store::new();
    let mut harness = harness_for(path, Theme::Dark, Some(store.annotations()));
    settle(&mut harness);

    // The page is drawn 800 pixels wide, 1.31 to the point: the line sits about 96 to 127
    // pixels down and starts 94 in.
    drag_over_page(&mut harness, vec2(90.0, 110.0), vec2(300.0, 110.0));
    let chosen = harness.state().chosen.as_ref().expect("chosen");
    assert_eq!(chosen.selection.text, "Hello world");
    harness.get_by_label("Green").click();
    harness.step();
    wait_for(&mut harness, |reader| {
        reader
            .page
            .as_ref()
            .is_some_and(|page| page.marks.len() == 1)
    });

    let saved = store
        .annotations()
        .highlights()
        .expect("read the highlights");
    assert_eq!(saved.len(), 1);
    assert_eq!(
        (saved[0].start.as_str(), saved[0].end.as_str()),
        ("/0", "/11")
    );
}
