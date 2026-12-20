//! Unit tests for laying out and drawing pages.

use image::{Rgb, RgbImage};

use super::*;

/// A small window at the scale of a desktop browser.
const WINDOW: Window = Window {
    width: 400,
    height: 300,
    scale: 1.0,
};
const WHITE: [u8; 3] = [255, 255, 255];
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

/// The page `markup` named `name` laid out in `window`, with `entries` as the rest of the book,
/// and the entries it asked for.
fn lay_out(
    markup: &str,
    name: &str,
    window: Window,
    entries: &[(&str, Vec<u8>)],
) -> (LaidOutPage, Vec<String>) {
    lay_out_styled(markup, name, window, &PageStyle::default(), entries)
}

/// The page `markup` named `name` laid out in `window` and styled with `style`, with `entries`
/// as the rest of the book, and the entries it asked for.
fn lay_out_styled(
    markup: &str,
    name: &str,
    window: Window,
    style: &PageStyle,
    entries: &[(&str, Vec<u8>)],
) -> (LaidOutPage, Vec<String>) {
    let mut asked = Vec::new();
    let page = LaidOutPage::new(markup.as_bytes(), name, window, style, |entry| {
        asked.push(entry.to_owned());
        Ok(entries
            .iter()
            .find(|(name, _)| *name == entry)
            .map(|(_, data)| data.clone()))
    })
    .expect("the page lays out");
    (page, asked)
}

/// Whether `colour` is close to `expected` (edges are smoothed).
fn near(colour: Rgb<u8>, expected: [u8; 3]) -> bool {
    colour
        .0
        .iter()
        .zip(expected)
        .all(|(channel, expected)| channel.abs_diff(expected) <= 8)
}

/// A `width` by `height` PNG of one `colour`.
fn png(width: u32, height: u32, colour: [u8; 3]) -> Vec<u8> {
    let mut png = Vec::new();
    RgbImage::from_pixel(width, height, Rgb(colour))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("PNG");
    png
}

/// A page of `blocks` stacked from the top with no margins: each a height and a colour.
fn blocks(blocks: &[(u32, &str)]) -> String {
    let mut page = String::from(r#"<html><body style="margin: 0">"#);
    for (height, colour) in blocks {
        let _ = write!(
            page,
            r#"<div style="height: {height}px; background: {colour}"></div>"#
        );
    }
    page.push_str("</body></html>");
    page
}

#[test]
fn stylesheets_and_images_come_from_the_book() {
    let page = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head>
<link rel="stylesheet" type="text/css" href="../styles/my%20style.css"/></head>
<body><div class="block"/><img src="../images/dot.png" width="100" height="100"/></body></html>"#;
    let style = b"body { background: #204060; margin: 0 }
        .block { width: 200px; height: 100px; background: #ff0000 }"
        .to_vec();
    let (mut laid_out, asked) = lay_out(
        page,
        "OEBPS/text/title.xhtml",
        WINDOW,
        &[
            ("OEBPS/styles/my style.css", style),
            ("OEBPS/images/dot.png", png(4, 4, [0, 200, 0])),
        ],
    );
    assert_eq!(
        asked,
        ["OEBPS/styles/my style.css", "OEBPS/images/dot.png"],
        "relative links resolve against the page's folder"
    );
    let picture = laid_out.draw(0);
    // The block covers 200 by 100, the image (below the block, which `<div/>` in XHTML closes)
    // 100 by 100, and the body's colour the rest.
    assert!(near(*picture.get_pixel(10, 10), RED));
    assert!(near(*picture.get_pixel(190, 90), RED));
    assert!(near(*picture.get_pixel(50, 150), [0, 200, 0]));
    assert!(near(*picture.get_pixel(300, 250), [0x20, 0x40, 0x60]));
}

#[test]
fn missing_resources_and_links_outside_the_book_are_skipped() {
    let page = r#"<html><head><link rel="stylesheet" href="gone.css"/>
<link rel="stylesheet" href="https://example.invalid/remote.css"/></head>
<body style="background: #00ff00"></body></html>"#;
    let (mut laid_out, asked) = lay_out(page, "page.html", WINDOW, &[]);
    assert_eq!(asked, ["gone.css"]);
    assert!(near(*laid_out.draw(0).get_pixel(200, 150), [0, 255, 0]));
}

#[test]
fn only_xhtml_names_are_read_as_xml() {
    // HTML parsing leaves `<div/>` open, so the second block sits inside the first; XML closes
    // it, so the second sits below.
    let page = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body style="margin: 0">
<div style="height: 100px"/><div style="height: 100px; background: #0000ff"></div></body></html>"#;
    let (mut xml, _) = lay_out(page, "title.XHTML", WINDOW, &[]);
    let xml = xml.draw(0);
    assert!(near(*xml.get_pixel(10, 150), BLUE));
    assert!(near(*xml.get_pixel(10, 50), WHITE));
    let (mut html, _) = lay_out(page, "title.html", WINDOW, &[]);
    assert!(near(*html.draw(0).get_pixel(10, 50), BLUE));
}

#[test]
fn images_are_shown_centred_on_dark_and_shrunk_to_fit() {
    let dark = [14, 14, 14];
    let small = vec![("OEBPS/my cover.png", png(100, 100, RED))];
    let (mut laid_out, asked) = lay_out("", "OEBPS/my cover.png", WINDOW, &small);
    assert_eq!(asked, ["OEBPS/my cover.png"]);
    let picture = laid_out.draw(0);
    assert!(near(*picture.get_pixel(200, 150), RED));
    assert!(near(*picture.get_pixel(10, 10), dark));
    // Twice the window's width: shrunk to the width, centred top to bottom.
    let wide = vec![("wide.png", png(800, 200, RED))];
    let (mut laid_out, _) = lay_out("", "wide.png", WINDOW, &wide);
    let picture = laid_out.draw(0);
    assert!(near(*picture.get_pixel(5, 150), RED));
    assert!(near(*picture.get_pixel(395, 150), RED));
    assert!(near(*picture.get_pixel(200, 20), dark));
}

#[test]
fn svg_files_are_shown_at_their_size_in_the_corner() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="200"><rect width="300" height="200" fill="#00aa00"/></svg>"##;
    let (mut laid_out, asked) = lay_out(
        "",
        "OEBPS/my c.svg",
        WINDOW,
        &[("OEBPS/my c.svg", svg.to_vec())],
    );
    assert_eq!(asked, ["OEBPS/my c.svg"]);
    let picture = laid_out.draw(0);
    assert!(near(*picture.get_pixel(5, 5), [0, 170, 0]));
    assert!(near(*picture.get_pixel(290, 190), [0, 170, 0]));
    assert!(near(*picture.get_pixel(320, 250), WHITE));
}

#[test]
fn text_files_are_shown_as_text_not_markup() {
    let page = text_view("a <b>bold</b> & more");
    assert!(page.contains("a &lt;b&gt;bold&lt;/b&gt; &amp; more</pre>"));
    let (mut laid_out, _) = lay_out(
        "<style>body { background: red }</style>",
        "notes.txt",
        WINDOW,
        &[],
    );
    assert!(near(*laid_out.draw(0).get_pixel(200, 150), WHITE));
}

#[test]
fn a_tall_page_scrolls_and_reports_its_height() {
    let page = blocks(&[(250, "#ff0000"), (500, "#0000ff"), (250, "#ff0000")]);
    let (mut laid_out, _) = lay_out(&page, "p.html", WINDOW, &[]);
    assert_eq!(laid_out.content_height(), 1000);
    assert!(near(*laid_out.draw(0).get_pixel(10, 100), RED));
    let scrolled = laid_out.draw(400);
    assert!(near(*scrolled.get_pixel(10, 0), BLUE));
    assert!(near(*scrolled.get_pixel(10, 299), BLUE));
    let bottom = laid_out.draw(700);
    assert!(near(*bottom.get_pixel(10, 20), BLUE));
    assert!(near(*bottom.get_pixel(10, 100), RED));
}

#[test]
fn a_short_page_is_as_tall_as_the_window() {
    let (laid_out, _) = lay_out(&blocks(&[(50, "#ff0000")]), "p.html", WINDOW, &[]);
    assert_eq!(laid_out.content_height(), WINDOW.height);
}

#[test]
fn resizing_lays_the_page_out_again() {
    // A block half the window wide, in CSS pixels; text-free so fonts do not matter.
    let page = r#"<body style="margin: 0"><div style="width: 50%; height: 100px; background: #f00"></div></body>"#;
    let (mut laid_out, _) = lay_out(page, "p.html", WINDOW, &[]);
    assert!(near(*laid_out.draw(0).get_pixel(250, 50), WHITE));
    let wider = Window {
        width: 600,
        height: 200,
        scale: 1.0,
    };
    laid_out.resize(wider);
    assert_eq!(laid_out.window(), wider);
    let picture = laid_out.draw(0);
    assert_eq!(picture.dimensions(), (600, 200));
    assert!(near(*picture.get_pixel(250, 50), RED));
    assert!(near(*picture.get_pixel(310, 50), WHITE));
}

#[test]
fn a_larger_scale_draws_everything_bigger() {
    let page = r#"<body style="margin: 0"><div style="width: 100px; height: 100px; background: #f00"></div></body>"#;
    let zoomed = Window {
        scale: 2.0,
        ..WINDOW
    };
    let (mut laid_out, _) = lay_out(page, "p.html", zoomed, &[]);
    let picture = laid_out.draw(0);
    assert!(near(*picture.get_pixel(190, 190), RED));
    assert!(near(*picture.get_pixel(210, 100), WHITE));
}

#[test]
fn fragments_are_found_at_their_offset() {
    let page = r#"<body style="margin: 0"><div style="height: 700px"></div>
<h2 id="part-two" style="margin: 0; height: 50px">Two</h2><a name="before-three"></a>
<div style="height: 60px"></div><p style="margin: 0">Words <a id="inside"></a>here</p></body>"#;
    let (mut laid_out, _) = lay_out(page, "p.html", WINDOW, &[]);
    assert_eq!(laid_out.fragment_offset("part-two"), Some(700));
    // The offset does not depend on where the page is scrolled to.
    let _ = laid_out.draw(500);
    assert_eq!(laid_out.fragment_offset("part-two"), Some(700));
    // Empty anchors: where the next box starts, or where their parent starts.
    assert_eq!(laid_out.fragment_offset("before-three"), Some(750));
    assert_eq!(laid_out.fragment_offset("inside"), Some(810));
    assert_eq!(laid_out.fragment_offset("missing"), None);
}

#[test]
fn matches_are_found_at_the_element_holding_them() {
    let page = r#"<body style="margin: 0"><p style="margin: 0; height: 300px">A needle</p>
<div style="height: 400px"></div><p style="margin: 0">Another <em>Needle</em></p></body>"#;
    let (laid_out, _) = lay_out(page, "p.html", WINDOW, &[]);
    assert_eq!(laid_out.search_offset("needle", 0), Some(0));
    assert_eq!(laid_out.search_offset("needle", 1), Some(700));
    assert_eq!(laid_out.search_offset("needle", 2), None);
    assert_eq!(laid_out.search_offset("thread", 0), None);
}

#[test]
fn a_match_inside_a_paragraph_is_found_at_its_line() {
    let page = r#"<body style="margin: 0"><p style="margin: 0; line-height: 20px">
one<br/>two<br/>a <b>needle</b> here</p></body>"#;
    let (laid_out, _) = lay_out(page, "p.html", WINDOW, &[]);
    assert_eq!(laid_out.search_offset("needle", 0), Some(40));
}

/// A page of `lines` lines of text, 20 CSS pixels apart.
fn lined_page(lines: usize) -> String {
    let text: Vec<String> = (1..=lines).map(|line| format!("line {line}")).collect();
    format!(
        r#"<body style="margin: 0"><p style="margin: 0; line-height: 20px">{}</p></body>"#,
        text.join("<br/>")
    )
}

#[test]
fn the_place_at_the_top_is_the_first_line_mostly_shown() {
    let (laid_out, _) = lay_out(&lined_page(40), "p.html", WINDOW, &[]);

    // The third line spans 40 to 60, so more than half of it is still shown at 45, and less
    // than half at 51.
    let place = laid_out.place_at(45).expect("text is shown");

    assert_eq!(place.excerpt, "line 3");
    assert_eq!(laid_out.place_offset(&place.path), Some(40));
    assert_eq!(
        laid_out.place_at(51).map(|place| place.excerpt).as_deref(),
        Some("line 4")
    );
    assert_eq!(
        laid_out.place_at(0).map(|place| place.excerpt).as_deref(),
        Some("line 1")
    );
}

#[test]
fn a_place_is_found_again_after_laying_out_anew() {
    let (mut laid_out, _) = lay_out(&lined_page(40), "p.html", WINDOW, &[]);
    let place = laid_out.place_at(200).expect("text is shown");
    assert_eq!(place.excerpt, "line 11");

    laid_out.resize(Window {
        scale: 2.0,
        ..WINDOW
    });

    assert_eq!(laid_out.place_offset(&place.path), Some(400));
}

#[test]
fn a_place_in_wrapped_text_follows_it_to_a_narrower_window() {
    let words = "word ".repeat(300);
    let page =
        format!(r#"<body style="margin: 0"><p style="line-height: 20px">{words}</p></body>"#);
    let (mut laid_out, _) = lay_out(&page, "p.html", WINDOW, &[]);
    let place = laid_out.place_at(300).expect("text is shown");
    let wide = laid_out.place_offset(&place.path).expect("found");

    laid_out.resize(Window {
        width: 200,
        ..WINDOW
    });
    let narrow = laid_out.place_offset(&place.path).expect("found");

    // Lines hold half as many words, so the same word is about twice as far down.
    assert!(narrow > wide * 3 / 2, "{wide} then {narrow}");
}

#[test]
fn dragging_across_lines_selects_their_text() {
    let (mut laid_out, _) = lay_out(&lined_page(40), "p.html", WINDOW, &[]);

    // From the start of line 3 to past the end of line 4, dragged either way.
    let selection = laid_out
        .select([0.0, 45.0], [390.0, 65.0])
        .expect("text chosen");
    let backwards = laid_out
        .select([390.0, 65.0], [0.0, 45.0])
        .expect("text chosen");

    assert_eq!(selection, backwards);
    assert!(selection.text.starts_with("line 3"), "{:?}", selection.text);
    assert!(selection.text.ends_with("line 4"), "{:?}", selection.text);
    let tops: Vec<f32> = selection.rects.iter().map(|rect| rect.top).collect();
    assert_eq!(tops, [40.0, 60.0]);
    let heights: Vec<f32> = selection.rects.iter().map(|rect| rect.height).collect();
    assert_eq!(heights, [20.0, 20.0]);
    assert!(selection.rects.iter().all(|rect| rect.width > 10.0));
    assert_eq!(
        laid_out.select([0.0, 45.0], [0.0, 45.0]),
        None,
        "nothing between"
    );
}

#[test]
fn a_saved_range_is_outlined_again_after_laying_out_anew() {
    let (mut laid_out, _) = lay_out(&lined_page(40), "p.html", WINDOW, &[]);
    let selection = laid_out
        .select([0.0, 45.0], [390.0, 65.0])
        .expect("text chosen");
    assert_eq!(
        laid_out.outline_range(&selection.start, &selection.end),
        selection.rects
    );

    laid_out.resize(Window {
        scale: 2.0,
        ..WINDOW
    });
    let tops: Vec<f32> = laid_out
        .outline_range(&selection.start, &selection.end)
        .iter()
        .map(|rect| rect.top)
        .collect();

    assert_eq!(tops, [80.0, 120.0]);
    assert_eq!(laid_out.outline_range("/4/9", "/4/10"), Vec::new());
}

#[test]
fn a_selection_in_a_scrolled_view_is_found_by_page_position() {
    let (mut laid_out, _) = lay_out(&lined_page(100), "p.html", WINDOW, &[]);
    let _ = laid_out.draw(1000);

    let selection = laid_out
        .select([0.0, 1005.0], [390.0, 1005.0])
        .expect("text chosen");

    assert_eq!(selection.text, "line 51");
}

#[test]
fn pages_without_text_have_no_places() {
    let page =
        r#"<body style="margin: 0"><div style="height: 900px; background: red"></div></body>"#;
    let (laid_out, _) = lay_out(page, "p.html", WINDOW, &[]);
    assert_eq!(laid_out.place_at(0), None);
    assert_eq!(
        laid_out.place_offset("/4/2/1:0"),
        Some(0),
        "an element's box stands in"
    );
    assert_eq!(laid_out.place_offset("/4/8"), None, "no 4th element");
}

#[test]
fn pages_are_read_by_their_extension() {
    assert_eq!(PageKind::of("a/b.XHTML"), PageKind::Xhtml);
    assert_eq!(PageKind::of("b.xml"), PageKind::Xhtml);
    assert_eq!(PageKind::of("b.htm"), PageKind::Html);
    assert_eq!(PageKind::of("no_extension"), PageKind::Html);
    assert_eq!(PageKind::of("c.Svg"), PageKind::Svg);
    assert_eq!(PageKind::of("c.jpeg"), PageKind::Image);
    assert_eq!(PageKind::of("c.txt"), PageKind::Text);
}

#[test]
fn file_names_are_escaped_as_urls() {
    assert_eq!(url_escape("my cover#1?.png"), "my%20cover%231%3F.png");
    assert_eq!(url_escape("caf\u{e9}~-_.png"), "caf%C3%A9~-_.png");
}

#[test]
fn premultiplied_pixels_are_laid_on_white() {
    let pixels = [0, 0, 0, 0, 128, 0, 0, 128, 10, 20, 30, 255];
    let picture = on_white(3, 1, &pixels);
    assert_eq!(picture.get_pixel(0, 0).0, [255, 255, 255]);
    assert_eq!(picture.get_pixel(1, 0).0, [255, 127, 127]);
    assert_eq!(picture.get_pixel(2, 0).0, [10, 20, 30]);
}

#[test]
fn a_range_starting_at_a_picture_in_the_text_is_outlined() {
    let picture = ("pic.png", png(20, 20, RED));
    let page = r#"<body style="margin: 0"><p style="margin: 0; line-height: 20px"><img src="pic.png"/>
after the picture</p></body>"#;
    let (mut laid_out, _) = lay_out(page, "p.html", WINDOW, &[picture]);

    let rects = laid_out.outline_range("/4/2/2", "/4/2/3:6");

    let first = rects.first().expect("the range is outlined");
    assert_eq!(first.left, 0.0, "from the picture");
}

#[test]
fn dragging_off_the_text_chooses_up_to_the_nearest_line() {
    // Lines at 20 to 40 and 40 to 60, a gap, then a line at 90 to 110; text starts at x = 20.
    let page = r#"<body style="margin: 20px"><p style="margin: 0 0 30px; line-height: 20px">
short<br/>second</p><p style="margin: 0; line-height: 20px">next</p></body>"#;
    let (mut laid_out, _) = lay_out(page, "p.html", WINDOW, &[]);
    let text = |laid_out: &mut LaidOutPage, to: [f32; 2]| {
        laid_out
            .select([20.0, 25.0], to)
            .map(|selection| selection.text)
    };

    // In the left margin beside the second line, in the gap below it, and below everything.
    assert_eq!(text(&mut laid_out, [5.0, 50.0]).as_deref(), Some("short\n"));
    assert_eq!(
        text(&mut laid_out, [390.0, 70.0]).as_deref(),
        Some("short\nsecond")
    );
    assert_eq!(
        text(&mut laid_out, [390.0, 299.0]).as_deref(),
        Some("short\nsecond next")
    );
    assert_eq!(
        text(&mut laid_out, [20.0, 5.0]),
        None,
        "above the start: nothing between"
    );
}

/// A paragraph of `count` narrow letters, set in `font` by the book, in a window too narrow for
/// them on one line.
fn narrow_letters(count: usize, font: &str) -> String {
    format!(
        r#"<p style="margin: 0; font-family: {font}; line-height: 20px">{}</p>"#,
        "i ".repeat(count)
    )
}

/// The height in CSS pixels of the page `markup` styled with `style`.
fn styled_height(markup: &str, style: &PageStyle) -> u32 {
    let narrow = Window {
        width: 200,
        height: 20,
        scale: 1.0,
    };
    lay_out_styled(markup, "page.html", narrow, style, &[])
        .0
        .content_height()
}

#[test]
fn the_readers_font_replaces_the_books_but_not_in_code() {
    let fixed = narrow_letters(400, "monospace");
    let sans = PageStyle {
        font: Font::SansSerif,
        ..PageStyle::default()
    };

    // Narrow letters in a proportional face take fewer lines than in a fixed-width one.
    assert!(styled_height(&fixed, &sans) < styled_height(&fixed, &PageStyle::default()));
    let code = format!("<code>{}</code>", narrow_letters(400, "monospace"));
    assert_eq!(
        styled_height(&code, &sans),
        styled_height(&code, &PageStyle::default()),
        "code keeps its face"
    );
}

#[test]
fn line_spacing_replaces_the_books() {
    let page = narrow_letters(400, "serif");
    let book = styled_height(&page, &PageStyle::default());
    let lines = (book - 16) / 20;
    let double = PageStyle {
        line_spacing: Some(2.0),
        ..PageStyle::default()
    };

    let spaced = styled_height(&page, &double);

    // The default text is 16 pixels, so each line becomes 32 tall; the body's default margins
    // of 8 pixels stay.
    assert_eq!(spaced, lines * 32 + 16);
    let ignored = PageStyle {
        line_spacing: Some(f32::NAN),
        ..PageStyle::default()
    };
    assert_eq!(
        styled_height(&page, &ignored),
        book,
        "a spacing that is not a number"
    );
}

#[test]
fn margins_and_colours_replace_the_books() {
    let page = r#"<body style="margin: 0; background: #ff0000; color: #0000ff">
        <div style="height: 40px; background: #0000ff"></div><p>Text</p></body>"#;
    let dark = Colours {
        text: [230, 230, 230],
        background: [20, 30, 40],
        link: [100, 150, 250],
    };
    let style = PageStyle {
        margin: 50,
        colours: Some(dark),
        ..PageStyle::default()
    };

    let (mut laid_out, _) = lay_out_styled(page, "page.html", WINDOW, &style, &[]);
    let picture = laid_out.draw(0);

    assert!(
        near(*picture.get_pixel(10, 10), dark.background),
        "the margin"
    );
    assert!(
        near(*picture.get_pixel(200, 10), dark.background),
        "the block is see-through"
    );
    assert!(
        near(*picture.get_pixel(200, 290), dark.background),
        "below the page's end"
    );
    let style = style.css().expect("a stylesheet");
    assert!(style.contains("#e6e6e6"), "{style}");
}

#[test]
fn a_view_drawn_after_another_shows_only_itself() {
    let page = format!(
        "<p>{}</p>",
        "Some words of text, line after line. ".repeat(400)
    );
    let (mut scrolled, _) = lay_out(&page, "page.html", WINDOW, &[]);
    let (mut fresh, _) = lay_out(&page, "page.html", WINDOW, &[]);

    let _ = scrolled.draw(0);
    let after_scrolling = scrolled.draw(150);

    assert!(
        after_scrolling == fresh.draw(150),
        "the view drawn before is not left under the new one"
    );
}
