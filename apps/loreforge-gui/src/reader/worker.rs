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
use loreforge_formats::render::{LaidOutPage, Window};

/// Where in a section to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scroll {
    /// This many device pixels from the top.
    Offset(u32),
    /// The end, as when turning back from the next section.
    End,
}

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
    /// The book is open, with this many sections.
    Opened { sections: usize, layout: Layout },
    /// A view was drawn.
    Drawn(Drawn),
    /// The book or a section could not be read.
    Failed(String),
}

/// A drawn view.
#[derive(Debug)]
pub struct Drawn {
    /// The section.
    pub section: usize,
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
    /// The views the window asks for.
    pub views: Receiver<View>,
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

    /// Draw `view`, reusing the section last drawn if it is the same one.
    fn draw(&mut self, view: &View) -> Result<Drawn, FormatError> {
        let window = view.window;
        let scroll_in = |height: u32| match view.scroll {
            Scroll::Offset(offset) => offset.min(height.saturating_sub(window.height)),
            Scroll::End => height.saturating_sub(window.height),
        };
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
                let scroll = scroll_in(height);
                let picture = page.draw(scroll);
                *current = Some((view.section, page));
                Ok(Drawn {
                    section: view.section,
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
                let scroll = scroll_in(height);
                let rows = window.height.min(height - scroll);
                let picture =
                    image::imageops::crop_imm(page, 0, scroll, page.width(), rows).to_image();
                Ok(Drawn {
                    section: view.section,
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
    if !channels.send(Reply::Opened { sections, layout }) {
        return;
    }
    // `recv` waits for the next view; the window closing its end ends the loop.
    while let Ok(mut view) = channels.views.recv() {
        // Only the latest view matters: skip any the window sent while this one was drawn.
        while let Ok(later) = channels.views.try_recv() {
            view = later;
        }
        let reply = book
            .draw(&view)
            .map_or_else(|error| Reply::Failed(error.to_string()), Reply::Drawn);
        if !channels.send(reply) {
            return;
        }
    }
}
