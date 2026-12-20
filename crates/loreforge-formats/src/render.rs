//! Laying out and drawing book pages (HTML, XHTML, SVG, images and plain text) with Blitz, a
//! pure-Rust HTML and CSS engine: Stylo for styles, Taffy for layout, Parley for text and Vello
//! for painting, all on the processor.
//!
//! A [`LaidOutPage`] is one page of a book laid out in a [`Window`]; it can be drawn at any
//! scroll position, and laid out again when the window changes. The page's stylesheets, images
//! and fonts come from the book through a loader the caller gives, so nothing is read from the
//! network or the file system. Like a browser opening a file, the page is treated by its
//! extension (see [`PageKind`]). Text is set in the computer's own fonts unless the book embeds
//! its own.
//!
//! Built with the `render` feature (on by default).

use std::fmt::{self, Write as _};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use anyrender::ImageRenderer as _;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, DocumentConfig, NodeId, UserAgentStylesheet};
use blitz_html::HtmlDocument;
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request, Url};
use blitz_traits::shell::{ColorScheme, Viewport};
use image::RgbImage;

use crate::cover::unquote;
use crate::{FormatError, html};

/// The URL scheme the book's entries are named with, so the engine resolves relative links
/// between them; the URL's path is the entry's name.
const SCHEME: &str = "book";

mod marks;
mod position;
mod search;
mod speech;
mod style;

use crate::text::fold;
pub use crate::text::{SearchHit, Selection, TextRect, compare_places};
pub use position::Place;
use search::PageText;
pub use speech::Sentence;
pub use style::{Colours, Font, PageStyle};

/// The window a page is laid out in and drawn to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    /// Width in device pixels.
    pub width: u32,
    /// Height in device pixels.
    pub height: u32,
    /// Device pixels per CSS pixel: 1 lays a page out as a desktop browser does at 100%, and
    /// larger values make text and pictures bigger (as a browser's zoom does).
    pub scale: f32,
}

impl Window {
    /// The engine's viewport for this window.
    fn viewport(self) -> Viewport {
        Viewport::new(self.width, self.height, self.scale, ColorScheme::Light)
    }
}

/// A resource the engine asked for, with the callback that takes its bytes.
type Fetch = (Url, Box<dyn NetHandler>);

/// Collects the engine's requests for resources so they are answered on the drawing thread.
///
/// Blitz requires its fetcher to be shareable across threads (`Send + Sync + 'static`), which an
/// open archive borrowed from the caller is not; so the fetcher only queues requests, and
/// [`LaidOutPage::new`] answers them with the caller's loader between layout passes.
struct Queue {
    /// Where requests go; a `Sender` may be shared between threads.
    requests: Sender<Fetch>,
}

impl NetProvider for Queue {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        // A closed queue only means the page has been dropped: the request is dropped too.
        let _ = self.requests.send((request.url, handler));
    }
}

/// How a browser shows a file, going by its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageKind {
    /// XHTML, read with an XML parser.
    Xhtml,
    /// HTML, and files of unknown kinds, read with an HTML parser.
    Html,
    /// An SVG image, shown at its own size in the corner.
    Svg,
    /// A raster image, shown centred on a dark background and shrunk to fit.
    Image,
    /// Plain text, shown preformatted.
    Text,
}

impl PageKind {
    /// The kind of the file `name`, by its extension.
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_formats::render::PageKind;
    ///
    /// assert_eq!(PageKind::of("OEBPS/text/chapter1.XHTML"), PageKind::Xhtml);
    /// assert_eq!(PageKind::of("images/cover.jpeg"), PageKind::Image);
    /// ```
    #[must_use]
    pub fn of(name: &str) -> Self {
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

/// One page of a book, laid out in a [`Window`] and ready to draw.
///
/// The page owns the engine's document, which is not shared between threads: create, lay out
/// and draw it on one thread.
pub struct LaidOutPage {
    /// The engine's document, styled and laid out.
    document: BaseDocument,
    /// The window it is laid out in.
    window: Window,
    /// The rasterizer, kept between drawings of the same size.
    renderer: VelloCpuImageRenderer,
    /// The rasterizer's premultiplied RGBA output, kept between drawings of the same size.
    pixels: Vec<u8>,
}

// `BaseDocument` has no `Debug`, so the page describes itself by its window.
impl fmt::Debug for LaidOutPage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LaidOutPage")
            .field("window", &self.window)
            .finish_non_exhaustive()
    }
}

impl LaidOutPage {
    /// The page `page`, the entry `name` of a book, laid out in `window` and styled with `style`
    /// over the book's own styles; `load` gives the bytes of another entry of the book by name,
    /// or `None` if it has none.
    ///
    /// The page is shown as a browser shows a file with its extension (see [`PageKind`]); text
    /// is decoded as an HTML file's is (its byte order mark or declared encoding, else UTF-8).
    /// Every resource the page links to is loaded now with `load`; a missing one is drawn as a
    /// browser draws a broken link, and links outside the book are not followed.
    ///
    /// # Errors
    ///
    /// Whatever `load` returns.
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_formats::render::{LaidOutPage, PageStyle, Window};
    ///
    /// let window = Window { width: 400, height: 300, scale: 1.0 };
    /// let page = b"<p style=\"height: 1000px\">A tall page</p>";
    /// let style = PageStyle::default();
    /// let mut laid_out = LaidOutPage::new(page, "text/p.html", window, &style, |_| Ok(None))?;
    /// assert!(laid_out.content_height() > 1000);
    /// let picture = laid_out.draw(500);
    /// assert_eq!(picture.dimensions(), (400, 300));
    /// # Ok::<(), loreforge_formats::FormatError>(())
    /// ```
    pub fn new(
        page: &[u8],
        name: &str,
        window: Window,
        style: &PageStyle,
        mut load: impl FnMut(&str) -> Result<Option<Vec<u8>>, FormatError>,
    ) -> Result<Self, FormatError> {
        let (sender, receiver) = channel();
        // The engine's own sheet comes first, so the reader's rules follow it in the cascade.
        // A page is styled once: the engine does not reliably restyle a document whose
        // user-agent sheets change, so a new style means laying the page out anew.
        let ua_stylesheets = std::iter::once(UserAgentStylesheet::default_sheet())
            .chain(style.sheet())
            .collect();
        let config = DocumentConfig {
            viewport: Some(window.viewport()),
            base_url: Some(format!("{SCHEME}:///{name}")),
            net_provider: Some(Arc::new(Queue { requests: sender })),
            ua_stylesheets,
            // `..` fills the remaining fields from `DocumentConfig::default()`.
            ..DocumentConfig::default()
        };
        let mut document = parse(page, name, config);
        load_resources(&mut document, &receiver, &mut load)?;
        document.resolve_at_time_origin();
        Ok(Self {
            document,
            window,
            renderer: VelloCpuImageRenderer::new(window.width, window.height),
            pixels: vec![0; pixel_bytes(window)],
        })
    }

    /// The window the page is laid out in.
    #[must_use]
    pub fn window(&self) -> Window {
        self.window
    }

    /// The height of the page's content in device pixels: how far it scrolls, plus the window.
    #[must_use]
    pub fn content_height(&self) -> u32 {
        let css_height = self.document.root_element().scroll_height();
        // Heights are small positive numbers of pixels; rounding up keeps the last line.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "see above"
        )]
        let height = (css_height * self.window.scale).ceil().max(0.0) as u32;
        height.max(self.window.height)
    }

    /// Lay the page out again in `window`, if it differs from the current one.
    pub fn resize(&mut self, window: Window) {
        if window == self.window {
            return;
        }
        self.document.set_viewport(window.viewport());
        self.document.resolve_at_time_origin();
        if (window.width, window.height) != (self.window.width, self.window.height) {
            // Resized in place: a new renderer would start its drawing threads again.
            self.renderer.resize(window.width, window.height);
            self.pixels = vec![0; pixel_bytes(window)];
        }
        self.window = window;
    }

    /// The window's view of the page scrolled down `scroll` device pixels, on white.
    #[must_use]
    pub fn draw(&mut self, scroll: u32) -> RgbImage {
        let Window {
            width,
            height,
            scale,
        } = self.window;
        // The engine scrolls in CSS pixels.
        self.document.set_viewport_scroll(blitz_dom::Point {
            x: 0.0,
            y: f64::from(scroll) / f64::from(scale),
        });
        let document = &mut self.document;
        // The rasterizer keeps the drawing commands it is given until it is reset, so without
        // this each view would be painted over all those drawn before it.
        self.renderer.reset();
        self.renderer.render(
            |scene| blitz_paint::paint_scene(scene, document, 1.0, width, height, 0, 0),
            &mut self.pixels,
        );
        on_white(width, height, &self.pixels)
    }

    /// The position, in device pixels from the top of the page, of the element with the id
    /// `fragment` (or the `<a>` named `fragment`), for following a link to `page.xhtml#fragment`.
    ///
    /// An element with no box of its own (such as the empty `<a id="...">` anchors books put
    /// before headings) is placed where the next sibling with a box starts, else where its
    /// nearest ancestor with a box starts.
    #[must_use]
    pub fn fragment_offset(&self, fragment: &str) -> Option<u32> {
        self.offset_of(self.document.get_fragment_target(fragment)?)
    }

    /// The position, in device pixels from the top of the page, of the top of the line holding
    /// the start of match number `occurrence` (from 0) of `query`, as [`search_page`] finds them.
    #[must_use]
    pub fn search_offset(&self, query: &str, occurrence: usize) -> Option<u32> {
        let text = PageText::of(&self.document);
        let start = *text.matches(&fold(query)).get(occurrence)?;
        let (node, offset) = text.point_at(&self.document, start)?;
        self.point_offset(node, offset)
    }

    /// The position, in device pixels from the top of the page, of `node` (see
    /// [`Self::top_of`]).
    fn offset_of(&self, node: NodeId) -> Option<u32> {
        // The rectangle is relative to the current scroll position.
        Some(self.to_device(self.top_of(node)? + self.document.viewport_scroll().y))
    }

    /// `top`, in CSS pixels from the top of the page, in device pixels.
    fn to_device(&self, top: f64) -> u32 {
        // Offsets are small positive numbers of pixels.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "see above"
        )]
        let offset = (top * f64::from(self.window.scale)).max(0.0) as u32;
        offset
    }

    /// The top of `node` in CSS pixels relative to the window, or of the box that stands in for
    /// it (see [`Self::fragment_offset`]).
    fn top_of(&self, node: NodeId) -> Option<f64> {
        // Only elements have boxes; asking the engine about a text node is an error.
        let rect = |id| {
            self.document
                .get_node(id)
                .filter(|node| node.element_data().is_some())?;
            self.document
                .get_client_bounding_rect(id)
                .filter(|rect| rect.width > 0.0 || rect.height > 0.0)
                .map(|rect| rect.y)
        };
        let mut current = node;
        loop {
            if let Some(top) = rect(current) {
                return Some(top);
            }
            let parent = self.document.get_node(current)?.parent?;
            let siblings = &self.document.get_node(parent)?.children;
            let after = siblings.iter().skip_while(|&&id| id != current).skip(1);
            if let Some(top) = after.copied().find_map(rect) {
                return Some(top);
            }
            current = parent;
        }
    }
}

/// The matches of `query` in the book page `page`, named `name` (see [`LaidOutPage::new`]), as
/// hits in `section`: case is ignored, and white space in the query or between blocks matches
/// any run of white space. Only the page's text is parsed; nothing is laid out or loaded.
///
/// # Examples
///
/// ```
/// use loreforge_formats::render::search_page;
///
/// let hits = search_page(b"<p>The spice must flow.</p>", "text/one.html", "SPICE", 0);
/// assert_eq!(hits.len(), 1);
/// assert_eq!(hits[0].snippet, "The spice must flow.");
/// ```
#[must_use]
pub fn search_page(page: &[u8], name: &str, query: &str, section: usize) -> Vec<SearchHit> {
    let config = DocumentConfig {
        base_url: Some(format!("{SCHEME}:///{name}")),
        ..DocumentConfig::default()
    };
    PageText::of(&parse(page, name, config)).hits(&fold(query), section)
}

/// The document of the book page `page`, named `name`, shown as a browser shows a file with its
/// extension (see [`PageKind`]).
fn parse(page: &[u8], name: &str, config: DocumentConfig) -> BaseDocument {
    // The image viewers link to the file by its own name, relative to the page's URL.
    let file_name = url_escape(name.rsplit('/').next().unwrap_or(name));
    match PageKind::of(name) {
        PageKind::Xhtml => HtmlDocument::from_xml(&html::decode(page), config),
        PageKind::Html => HtmlDocument::from_html(&html::decode(page), config),
        PageKind::Svg => HtmlDocument::from_html(
            &format!(r#"<html><body style="margin: 0"><img src="{file_name}"></body></html>"#),
            config,
        ),
        PageKind::Image => HtmlDocument::from_html(&image_view(&file_name), config),
        PageKind::Text => HtmlDocument::from_html(&text_view(&html::decode(page)), config),
    }
    .into_inner()
}

/// The bytes of the rasterizer's output for `window`: four (red, green, blue, alpha) per pixel.
fn pixel_bytes(window: Window) -> usize {
    window.width as usize * window.height as usize * 4
}

/// A page showing the image `file_url` as a browser shows an image file: centred on a dark
/// background, shrunk to fit if it is larger than the window.
fn image_view(file_url: &str) -> String {
    format!(
        "<html><body style=\"margin: 0; height: 100vh; display: flex; align-items: center; \
         justify-content: center; background: rgb(14, 14, 14)\">\
         <img style=\"max-width: 100%; max-height: 100%\" src=\"{file_url}\"></body></html>"
    )
}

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
    RgbImage::from_raw(width, height, opaque).expect("three bytes for each pixel of the window")
}

#[cfg(test)]
mod tests;
