//! The reader's worker thread: it owns the open book, and lays out and draws what the window
//! asks for, so the window never waits on it.

use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};

use eframe::egui;
use image::RgbImage;
use loreforge_formats::FormatError;
use loreforge_formats::comic::Comic;
use loreforge_formats::epub::Book;
use loreforge_formats::paged::PagedBook;
use loreforge_formats::pdf::Document;
use loreforge_formats::render::{LaidOutPage, SearchHit, Window};
use loreforge_formats::toc::{Anchor, TocEntry};

/// Where in a section to show.
#[derive(Debug, Clone, PartialEq)]
pub enum Scroll {
    /// This many device pixels from the top.
    Offset(u32),
    /// The end, as when turning back from the next section.
    End,
    /// Where the element with this id starts (an EPUB link's `#fragment`); the top if there is
    /// none, or the section is a fixed page.
    Fragment(String),
    /// This far down, from 0 at the top to 1 at the bottom.
    Fraction(f32),
    /// The line holding the start of match number `occurrence` (from 0) of `query`; the top if
    /// there is no such match.
    Match { query: String, occurrence: usize },
    /// The line holding a place in the text (see [`Anchor::Text`]); the top if there is no such
    /// place, or the section is a fixed page.
    Place(String),
}

impl Scroll {
    /// Where `anchor`, from a table of contents, says to show.
    pub fn to(anchor: &Anchor) -> Self {
        match anchor {
            Anchor::Top => Self::Offset(0),
            Anchor::Fragment(id) => Self::Fragment(id.clone()),
            Anchor::Fraction(fraction) => Self::Fraction(*fraction),
            Anchor::Text(path) => Self::Place(path.clone()),
        }
    }

    /// The offset in device pixels this asks for in a section `height` pixels tall seen
    /// through a window `window_height` tall, finding fragments and matches in the page with
    /// `locate`; never past where the section's end reaches the window's bottom.
    fn offset_in(
        &self,
        height: u32,
        window_height: u32,
        locate: impl FnOnce(&Self) -> Option<u32>,
    ) -> u32 {
        let bottom = height.saturating_sub(window_height);
        let offset = match self {
            Self::Offset(offset) => *offset,
            Self::End => bottom,
            Self::Fragment(_) | Self::Match { .. } | Self::Place(_) => locate(self).unwrap_or(0),
            Self::Fraction(fraction) => {
                // A fraction of a section's height is a small non-negative number of pixels.
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "see above"
                )]
                let offset =
                    (f64::from(height) * f64::from(fraction.clamp(0.0, 1.0))).round() as u32;
                offset
            }
        };
        offset.min(bottom)
    }
}

/// What the window asks the worker for.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// Draw a view.
    Show(View),
    /// Find text in the book.
    Search(String),
    /// Tell where the view drawn last of `section`, scrolled down `scroll` device pixels, is,
    /// in a way that survives laying the book out again.
    Locate { section: usize, scroll: u32 },
}

/// Most matches a search lists.
pub const MAX_HITS: usize = 1000;

/// What the window wants the worker to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    /// The section: a chapter of a flowing book, a page of a fixed one.
    pub section: usize,
    /// Where in the section.
    pub scroll: Scroll,
    /// The window's size and scale.
    pub window: Window,
}

/// How a book's sections are shaped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Chapters whose text flows to fit the window (EPUB).
    Flowing,
    /// Pages of a fixed shape, drawn to the window's width (PDF, comics).
    Fixed,
}

/// What the worker sends back.
#[derive(Debug)]
pub enum Reply {
    /// The book is open, with this many sections, shaped so, and this table of contents.
    Opened {
        sections: usize,
        layout: Layout,
        contents: Vec<TocEntry>,
    },
    /// A view was drawn.
    Drawn(Drawn),
    /// A search finished: the query, and its first [`MAX_HITS`] matches in reading order.
    Found { query: String, hits: Vec<SearchHit> },
    /// Where a view asked about with [`Request::Locate`] is, with the start of the text there
    /// (empty if none is shown).
    Located {
        section: usize,
        anchor: Anchor,
        excerpt: String,
    },
    /// The book or a section could not be read.
    Failed(String),
}

/// A drawn view.
#[derive(Debug)]
pub struct Drawn {
    /// The section.
    pub section: usize,
    /// Where in the section the view asked for.
    pub asked: Scroll,
    /// Where it was drawn from, in device pixels from the section's top.
    pub scroll: u32,
    /// The section's height in device pixels.
    pub height: u32,
    /// The window it was drawn for.
    pub window: Window,
    /// The picture: as wide as the window, and as tall unless the section ends sooner.
    pub picture: RgbImage,
}

/// The worker's ends of its channels to the window.
pub struct Channels {
    /// What the window asks for.
    pub requests: Receiver<Request>,
    /// Where the replies go.
    pub replies: Sender<Reply>,
    /// The window's context, asked to redraw when a reply is sent.
    pub ctx: egui::Context,
}

impl Channels {
    /// Send `reply` and wake the window to show it. Returns `false` once the window is gone.
    fn send(&self, reply: Reply) -> bool {
        let sent = self.replies.send(reply).is_ok();
        self.ctx.request_repaint();
        sent
    }
}

/// An open book, with the section last drawn kept for the next view of it.
enum OpenBook {
    /// An EPUB, and its chapter last laid out (boxed, as a laid-out page is large and the
    /// other variant small).
    Flowing(
        Book<std::io::BufReader<std::fs::File>>,
        Option<(usize, Box<LaidOutPage>)>,
    ),
    /// A PDF or comic, and its page last drawn: its index, and the picture of all of it.
    Fixed(Box<dyn PagedBook>, Option<(usize, RgbImage)>),
}

impl OpenBook {
    /// Open the book at `path`, telling its format by its extension.
    fn open(path: &Path) -> Result<Self, FormatError> {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        Ok(match extension.as_str() {
            "pdf" => Self::Fixed(Box::new(Document::open(path)?), None),
            "cbz" | "cbr" | "cb7" => Self::Fixed(Box::new(Comic::open(path)?), None),
            _ => Self::Flowing(Book::open(path)?, None),
        })
    }

    /// How many sections the book has, and how they are shaped.
    fn sections(&self) -> (usize, Layout) {
        match self {
            Self::Flowing(book, _) => (book.spine().len(), Layout::Flowing),
            Self::Fixed(book, _) => (book.page_count(), Layout::Fixed),
        }
    }

    /// The first [`MAX_HITS`] matches of `query`; text is found in EPUBs only, for now.
    fn search(&mut self, query: &str) -> Result<Vec<SearchHit>, FormatError> {
        match self {
            Self::Flowing(book, _) => {
                let mut hits = book.search(query)?;
                hits.truncate(MAX_HITS);
                Ok(hits)
            }
            Self::Fixed(..) => Ok(Vec::new()),
        }
    }

    /// The book's table of contents; comics have none.
    fn contents(&mut self) -> Vec<TocEntry> {
        match self {
            Self::Flowing(book, _) => book.table_of_contents(),
            Self::Fixed(book, _) => book.table_of_contents(),
        }
    }

    /// Where `section` scrolled down `scroll` device pixels is, and the start of the text there:
    /// the place in the text at the top if the section was the last drawn and shows text, else
    /// how far down it is.
    fn locate(&self, section: usize, scroll: u32) -> (Anchor, String) {
        let height = match self {
            Self::Flowing(_, Some((shown, page))) if *shown == section => {
                if let Some(place) = page.place_at(scroll) {
                    return (Anchor::Text(place.path), place.excerpt);
                }
                page.content_height()
            }
            Self::Fixed(_, Some((shown, page))) if *shown == section => page.height(),
            Self::Flowing(..) | Self::Fixed(..) => return (Anchor::Top, String::new()),
        };
        // Heights and offsets are far below f32's exact range.
        #[expect(clippy::cast_precision_loss, reason = "see above")]
        let fraction = scroll as f32 / height.max(1) as f32;
        (Anchor::Fraction(fraction), String::new())
    }

    /// Draw `view`, reusing the section last drawn if it is the same one.
    fn draw(&mut self, view: &View) -> Result<Drawn, FormatError> {
        let window = view.window;
        match self {
            Self::Flowing(book, current) => {
                let mut page = match current.take() {
                    Some((section, mut page)) if section == view.section => {
                        page.resize(window);
                        page
                    }
                    _ => Box::new(book.lay_out(view.section, window)?),
                };
                let height = page.content_height();
                let scroll = view
                    .scroll
                    .offset_in(height, window.height, |scroll| match scroll {
                        Scroll::Fragment(id) => page.fragment_offset(id),
                        Scroll::Match { query, occurrence } => {
                            page.search_offset(query, *occurrence)
                        }
                        Scroll::Place(path) => page.place_offset(path),
                        Scroll::Offset(_) | Scroll::End | Scroll::Fraction(_) => None,
                    });
                let picture = page.draw(scroll);
                *current = Some((view.section, page));
                Ok(Drawn {
                    section: view.section,
                    asked: view.scroll.clone(),
                    scroll,
                    height,
                    window,
                    picture,
                })
            }
            Self::Fixed(book, current) => {
                // The page is drawn whole once for each width; scrolling only crops it.
                let page = match current.take() {
                    Some((section, page))
                        if section == view.section && page.width() == window.width =>
                    {
                        page
                    }
                    _ => book.draw_page(view.section, window.width)?,
                };
                // `insert` stores the page and lends it back.
                let (_, page) = current.insert((view.section, page));
                let height = page.height();
                let scroll = view.scroll.offset_in(height, window.height, |_| None);
                let rows = window.height.min(height - scroll);
                let picture =
                    image::imageops::crop_imm(page, 0, scroll, page.width(), rows).to_image();
                Ok(Drawn {
                    section: view.section,
                    asked: view.scroll.clone(),
                    scroll,
                    height,
                    window,
                    picture,
                })
            }
        }
    }
}

/// Open the book at `path` and draw the views the window asks for, until it closes its end of
/// either channel.
pub fn work(path: &Path, channels: &Channels) {
    let mut book = match OpenBook::open(path) {
        Ok(book) => book,
        Err(error) => {
            channels.send(Reply::Failed(error.to_string()));
            return;
        }
    };
    let (sections, layout) = book.sections();
    let contents = book.contents();
    if !channels.send(Reply::Opened {
        sections,
        layout,
        contents,
    }) {
        return;
    }
    // `recv` waits for the next request; the window closing its end ends the loop.
    while let Ok(first) = channels.requests.recv() {
        // Searches and questions are answered in order; of the views asked for meanwhile, only
        // the latest matters, so it alone is drawn.
        let mut view = None;
        for request in std::iter::once(first).chain(channels.requests.try_iter()) {
            match request {
                Request::Show(asked) => view = Some(asked),
                Request::Search(query) => {
                    let reply = book.search(&query).map_or_else(
                        |error| Reply::Failed(error.to_string()),
                        |hits| Reply::Found { query, hits },
                    );
                    if !channels.send(reply) {
                        return;
                    }
                }
                Request::Locate { section, scroll } => {
                    let (anchor, excerpt) = book.locate(section, scroll);
                    if !channels.send(Reply::Located {
                        section,
                        anchor,
                        excerpt,
                    }) {
                        return;
                    }
                }
            }
        }
        let Some(view) = view else {
            continue;
        };
        let reply = book
            .draw(&view)
            .map_or_else(|error| Reply::Failed(error.to_string()), Reply::Drawn);
        if !channels.send(reply) {
            return;
        }
    }
}
