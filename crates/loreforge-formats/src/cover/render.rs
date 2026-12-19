//! Drawing a book page as a cover picture, as Calibre draws an EPUB's first page when the book
//! has no cover image.
//!
//! Calibre opens the page in a browser engine whose window is an A4 sheet (210 by 297 mm at 96
//! CSS pixels to the inch) drawn 1240 pixels wide, and saves the window's first screen as a
//! JPEG; anything below it is cut off. Like a browser opening a file, it treats the page by its
//! extension: markup, an SVG or raster image shown on its own, or plain text. LoreForge does the
//! same with Blitz, a pure-Rust HTML and CSS engine, reading the page's stylesheets, images and
//! fonts from the book. Text is set in the computer's own fonts, which may differ from the ones
//! Calibre bundles.

use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use anyrender::ImageRenderer as _;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, DocumentConfig};
use blitz_html::HtmlDocument;
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request, Url};
use blitz_traits::shell::{ColorScheme, Viewport};
use image::RgbImage;

use crate::cover::{JPEG_QUALITY, encode_jpeg, unquote};
use crate::{FormatError, html};

/// The size of the picture, in pixels: Calibre's window for drawing pages.
pub(crate) const PAGE_SIZE: (u32, u32) = (1240, 1752);
/// Device pixels per CSS pixel: Calibre's window is an A4 sheet's width, 210 mm at 96 CSS pixels
/// to the inch, drawn [`PAGE_SIZE`] wide.
#[expect(clippy::cast_precision_loss, reason = "1240 is exact in an f32")]
const PAGE_SCALE: f32 = PAGE_SIZE.0 as f32 / (210.0 / 25.4 * 96.0);
/// The URL scheme the book's entries are named with, so the engine resolves relative links
/// between them; the URL's path is the entry's name.
const SCHEME: &str = "book";

/// A resource the engine asked for, with the callback that takes its bytes.
type Fetch = (Url, Box<dyn NetHandler>);

/// Collects the engine's requests for resources so they are answered on the drawing thread.
///
/// Blitz requires its fetcher to be shareable across threads (`Send + Sync + 'static`), which an
/// open archive borrowed from the caller is not; so the fetcher only queues requests, and
/// [`render_page`] answers them from the archive between layout passes.
struct Queue {
    /// Where requests go; a `Sender` may be shared between threads.
    requests: Sender<Fetch>,
}

impl NetProvider for Queue {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        // A closed queue only means the drawing has ended: the request is dropped.
        let _ = self.requests.send((request.url, handler));
    }
}

/// How a browser shows a file, going by its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageKind {
    /// XHTML, read with an XML parser.
    Xhtml,
    /// HTML, and files of unknown kinds, read with an HTML parser.
    Html,
    /// An SVG image, shown at its own size in the corner.
    Svg,
    /// A raster image. A browser shows it centred on a dark background, but Calibre takes its
    /// picture before the image is drawn, so the picture is the background alone.
    Image,
    /// Plain text, shown preformatted.
    Text,
}

impl PageKind {
    /// The kind of the file `name`.
    fn of(name: &str) -> Self {
        let extension = name
            .rsplit_once('.')
            .map_or_else(String::new, |(_, extension)| extension.to_ascii_lowercase());
        match extension.as_str() {
            "xhtml" | "xht" | "xml" => Self::Xhtml,
            "svg" => Self::Svg,
            "png" | "gif" | "jpg" | "jpeg" | "webp" | "bmp" | "ico" => Self::Image,
            "txt" | "text" => Self::Text,
            _ => Self::Html,
        }
    }
}

/// The page `page`, the entry `name` of a book, drawn as a JPEG of [`PAGE_SIZE`] on white;
/// `load` gives the bytes of another entry of the book by name, or `None` if it has none.
///
/// The page is shown as a browser shows a file with its extension (see [`PageKind`]); text is
/// decoded as [`html::decode`] decodes it. Resources the page links to are looked up with `load`;
/// a missing one is drawn as a browser draws a broken link.
///
/// # Errors
///
/// Whatever `load` returns, and [`FormatError::Image`] if the picture cannot be encoded.
pub(crate) fn render_page(
    page: &[u8],
    name: &str,
    mut load: impl FnMut(&str) -> Result<Option<Vec<u8>>, FormatError>,
) -> Result<Vec<u8>, FormatError> {
    let (sender, receiver) = channel();
    let config = DocumentConfig {
        viewport: Some(Viewport::new(
            PAGE_SIZE.0,
            PAGE_SIZE.1,
            PAGE_SCALE,
            ColorScheme::Light,
        )),
        base_url: Some(format!("{SCHEME}:///{name}")),
        net_provider: Some(Arc::new(Queue { requests: sender })),
        // `..` fills the remaining fields from `DocumentConfig::default()`.
        ..DocumentConfig::default()
    };
    // The SVG viewer links to the file by its own name, relative to the page's URL.
    let file_name = name.rsplit('/').next().unwrap_or(name);
    let mut document = match PageKind::of(name) {
        PageKind::Xhtml => HtmlDocument::from_xml(&html::decode(page), config),
        PageKind::Html => HtmlDocument::from_html(&html::decode(page), config),
        PageKind::Svg => HtmlDocument::from_html(
            &format!(
                r#"<html><body style="margin: 0"><img src="{}"></body></html>"#,
                url_escape(file_name)
            ),
            config,
        ),
        PageKind::Image => HtmlDocument::from_html(IMAGE_VIEW, config),
        PageKind::Text => HtmlDocument::from_html(&text_view(&html::decode(page)), config),
    }
    .into_inner();
    load_resources(&mut document, &receiver, &mut load)?;
    document.resolve_at_time_origin();
    let (width, height) = PAGE_SIZE;
    // Four bytes (red, green, blue, alpha) per pixel; the sizes are small constants.
    let mut pixels = vec![0; width as usize * height as usize * 4];
    VelloCpuImageRenderer::new(width, height).render(
        |scene| blitz_paint::paint_scene(scene, &mut document, 1.0, width, height, 0, 0),
        &mut pixels,
    );
    encode_jpeg(&on_white(width, height, &pixels), JPEG_QUALITY)
}

/// What Calibre's picture of a raster image file shows: the browser's dark image viewer, before
/// the image is drawn in it.
const IMAGE_VIEW: &str = "<html><body style=\"background: rgb(14, 14, 14)\"></body></html>";

/// A page showing `text` as a browser shows a text file: preformatted, wrapped at the window's
/// edge.
fn text_view(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len() + 128);
    escaped.push_str(r#"<html><body><pre style="word-wrap: break-word; white-space: pre-wrap">"#);
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            other => escaped.push(other),
        }
    }
    escaped.push_str("</pre></body></html>");
    escaped
}

/// `name` with every byte but ASCII letters, digits and `-._~` written as `%XX`, so it can stand
/// as a relative URL in an attribute.
fn url_escape(name: &str) -> String {
    let mut escaped = String::with_capacity(name.len() * 3);
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            escaped.push(char::from(byte));
        } else {
            // `write!` to a `String` cannot fail.
            let _ = write!(escaped, "%{byte:02X}");
        }
    }
    escaped
}

/// Answer the requests `document` queued on `receiver` with `load`, until a pass queues none.
///
/// Answers are applied by `handle_messages`, which can queue more requests: a stylesheet's
/// imports, fonts and background images.
fn load_resources(
    document: &mut BaseDocument,
    receiver: &Receiver<Fetch>,
    load: &mut impl FnMut(&str) -> Result<Option<Vec<u8>>, FormatError>,
) -> Result<(), FormatError> {
    loop {
        // `try_iter` takes what is queued now without waiting for more.
        let mut answered = false;
        for (url, handler) in receiver.try_iter() {
            answered = true;
            let found = match entry_name(&url) {
                Some(entry) => load(&entry)?,
                None => None,
            };
            match found {
                Some(bytes) => handler.bytes(url.into(), Bytes::from(bytes)),
                None => handler.error(url.into(), "not in the book".to_owned()),
            }
        }
        if !answered {
            return Ok(());
        }
        document.handle_messages();
    }
}

/// The name of the book entry `url` points to, or `None` for a URL outside the book.
fn entry_name(url: &Url) -> Option<String> {
    (url.scheme() == SCHEME).then(|| unquote(url.path().trim_start_matches('/')).into_owned())
}

/// The `width` by `height` premultiplied RGBA `pixels` laid on white.
fn on_white(width: u32, height: u32, pixels: &[u8]) -> RgbImage {
    // With premultiplied alpha, a colour over white is the colour plus white's share, 255 - alpha.
    // `as_chunks` views the bytes as four-byte arrays (and a remainder, empty here).
    let opaque = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[red, green, blue, alpha]| {
            let white = 255 - alpha;
            [
                red.saturating_add(white),
                green.saturating_add(white),
                blue.saturating_add(white),
            ]
        })
        .collect();
    RgbImage::from_raw(width, height, opaque).expect("three bytes for each pixel of the page")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use image::{Rgb, RgbImage};

    use super::*;

    /// The page `markup` named `name` drawn with `entries` as the rest of the book, decoded.
    fn draw(markup: &str, name: &str, entries: &[(&str, Vec<u8>)]) -> (RgbImage, Vec<String>) {
        let entries: HashMap<&str, &Vec<u8>> =
            entries.iter().map(|(name, data)| (*name, data)).collect();
        let mut asked = Vec::new();
        let jpeg = render_page(markup.as_bytes(), name, |entry| {
            asked.push(entry.to_owned());
            Ok(entries.get(entry).map(|data| (*data).clone()))
        })
        .expect("the page draws");
        let picture = image::load_from_memory(&jpeg).expect("a JPEG").to_rgb8();
        (picture, asked)
    }

    /// Whether `colour` is within JPEG's error of `expected`.
    fn near(colour: Rgb<u8>, expected: [u8; 3]) -> bool {
        colour
            .0
            .iter()
            .zip(expected)
            .all(|(channel, expected)| channel.abs_diff(expected) <= 12)
    }

    #[test]
    fn an_empty_page_is_a_white_page_of_calibres_size() {
        let (picture, asked) = draw("<html><body></body></html>", "p.html", &[]);
        assert_eq!(picture.dimensions(), PAGE_SIZE);
        assert!(picture.pixels().all(|pixel| near(*pixel, [255, 255, 255])));
        assert_eq!(asked, [""; 0]);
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
        let (picture, asked) = draw(
            page,
            "OEBPS/text/title.xhtml",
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
        // CSS pixels are about 1.56 picture pixels: the block covers 312 by 156, the image
        // (below the block, which `<div/>` in XHTML closes) 156 by 156, and the body's colour the
        // rest.
        assert!(near(*picture.get_pixel(10, 10), [255, 0, 0]));
        assert!(near(*picture.get_pixel(290, 140), [255, 0, 0]));
        assert!(near(*picture.get_pixel(75, 225), [0, 200, 0]));
        assert!(near(*picture.get_pixel(600, 1000), [0x20, 0x40, 0x60]));
    }

    #[test]
    fn missing_resources_and_links_outside_the_book_are_skipped() {
        let page = r#"<html><head><link rel="stylesheet" href="gone.css"/>
<link rel="stylesheet" href="https://example.invalid/remote.css"/></head>
<body style="background: #00ff00"></body></html>"#;
        let (picture, asked) = draw(page, "page.html", &[]);
        assert_eq!(asked, ["gone.css"]);
        assert!(near(*picture.get_pixel(620, 876), [0, 255, 0]));
    }

    #[test]
    fn only_xhtml_names_are_read_as_xml() {
        // HTML parsing leaves `<div/>` open, so the second block sits inside the first; XML
        // closes it, so the second sits below.
        let page = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body style="margin: 0">
<div style="height: 100px"/><div style="height: 100px; background: #0000ff"></div></body></html>"#;
        let blue = [0, 0, 255];
        let (xml, _) = draw(page, "title.XHTML", &[]);
        assert!(near(*xml.get_pixel(10, 200), blue));
        assert!(near(*xml.get_pixel(10, 100), [255, 255, 255]));
        let (html, _) = draw(page, "title.html", &[]);
        assert!(near(*html.get_pixel(10, 100), blue));
    }

    /// A `width` by `height` PNG of one `colour`.
    fn png(width: u32, height: u32, colour: [u8; 3]) -> Vec<u8> {
        let mut png = Vec::new();
        RgbImage::from_pixel(width, height, Rgb(colour))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("PNG");
        png
    }

    #[test]
    fn image_files_are_an_empty_dark_page_as_calibre_draws_them() {
        let image = vec![("OEBPS/cover.png", png(100, 100, [255, 0, 0]))];
        let (picture, asked) = draw("", "OEBPS/cover.png", &image);
        assert_eq!(asked, [""; 0], "the image is not read");
        assert!(picture.pixels().all(|pixel| near(*pixel, [14, 14, 14])));
    }

    #[test]
    fn svg_files_are_shown_at_their_size_in_the_corner() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="200"><rect width="300" height="200" fill="#00aa00"/></svg>"##;
        let (picture, asked) = draw("", "OEBPS/my c.svg", &[("OEBPS/my c.svg", svg.to_vec())]);
        assert_eq!(asked, ["OEBPS/my c.svg"]);
        assert!(near(*picture.get_pixel(5, 5), [0, 170, 0]));
        assert!(near(*picture.get_pixel(460, 300), [0, 170, 0]));
        assert!(near(*picture.get_pixel(480, 330), [255, 255, 255]));
    }

    #[test]
    fn text_files_are_shown_as_text_not_markup() {
        let page = text_view("a <b>bold</b> & more");
        assert!(page.contains("a &lt;b&gt;bold&lt;/b&gt; &amp; more</pre>"));
        let (picture, _) = draw("<style>body { background: red }</style>", "notes.txt", &[]);
        assert!(near(*picture.get_pixel(620, 876), [255, 255, 255]));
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
}
