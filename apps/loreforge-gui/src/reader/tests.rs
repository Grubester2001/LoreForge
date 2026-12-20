//! Tests for the reader window, driving it with `egui_kittest` (which draws extra viewports as
//! windows inside the test's own) and a small EPUB written to a temporary folder.

use std::fmt::Write as _;
use std::io::Write;
use std::time::{Duration, Instant};

use eframe::egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use zip::write::SimpleFileOptions;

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
    (folder, harness_for(path, theme))
}

/// A harness showing a reader for the book at `path`, in `theme`, 800 by 900 points.
fn harness_for(path: PathBuf, theme: Theme) -> Harness<'static, Reader> {
    // The harness makes its own context, so the worker wakes this one instead; `settle` draws
    // frames until the page arrives, so nothing waits on the wake-up.
    let ctx = egui::Context::default();
    let reader = Reader::open(path, "A Book", &ctx).expect("start the reader");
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
                        && match view.scroll {
                            Scroll::Offset(offset) => {
                                shown.scroll
                                    == offset.min(shown.height.saturating_sub(shown.window.height))
                            }
                            // Settled into an offset once drawn.
                            Scroll::End
                            | Scroll::Fragment(_)
                            | Scroll::Fraction(_)
                            | Scroll::Match { .. } => false,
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
fn a_book_that_cannot_be_opened_says_why() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let ctx = egui::Context::default();
    let reader = Reader::open(folder.path().join("missing.epub"), "Missing", &ctx).expect("start");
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
    let mut harness = harness_for(path, Theme::Dark);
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
