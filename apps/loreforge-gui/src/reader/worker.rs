//! The reader's worker thread: it owns the open book, and lays out and draws what the window
//! asks for, so the window never waits on it.

use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};

use eframe::egui;
use image::RgbImage;
use loreforge_core::library::calibre::HighlightId;
use loreforge_formats::FormatError;
use loreforge_formats::comic::Comic;
use loreforge_formats::epub::Book;
use loreforge_formats::paged::PagedBook;
use loreforge_formats::pdf::Document;
use loreforge_formats::render::{
    LaidOutPage, PageStyle, SearchHit, Selection, Sentence, TextRect, Window,
};
use loreforge_formats::text::FixedText;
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
    /// Choose the text of `section` dragged over from `from` to `to`, `[x, y]` in device pixels
    /// from the section's top left.
    Select {
        section: usize,
        from: [f32; 2],
        to: [f32; 2],
    },
    /// Outline these ranges (highlights, and the sentence being read aloud) wherever their
    /// section is drawn, in place of those before.
    Highlights(Vec<Range>),
    /// The sentences of `section` to read aloud, from the one at the top of the view drawn last
    /// of it, scrolled down `scroll` device pixels.
    Sentences { section: usize, scroll: u32 },
}

/// What a range of the text is outlined for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outline {
    /// A highlight.
    Highlight(HighlightId),
    /// The sentence being read aloud.
    Spoken,
}

/// An outlined range of the book's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    /// What it is outlined for.
    pub id: Outline,
    /// Its section.
    pub section: usize,
    /// Where it starts, as a place in the text.
    pub start: String,
    /// Where it ends.
    pub end: String,
}

/// The outline of part of a range: what it is outlined for, and a rectangle of it, in device
/// pixels from the section's top left.
pub type Mark = (Outline, TextRect);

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
    /// How flowing text is styled (fixed pages are pictures, drawn as they are).
    pub style: PageStyle,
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
    /// The book is open, with this many sections, shaped so, and this table of contents; each
    /// section weighs `weights` of the book (its size in bytes, or 1 for each fixed page). `text`
    /// says whether its pages carry text to search and mark (comics do not).
    Opened {
        sections: usize,
        layout: Layout,
        text: bool,
        contents: Vec<TocEntry>,
        weights: Vec<u64>,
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
    /// The text chosen with [`Request::Select`], if any.
    Selected {
        section: usize,
        selection: Option<Selection>,
    },
    /// The highlights of `section` as last drawn, outlined anew after they changed.
    Marked { section: usize, marks: Vec<Mark> },
    /// The sentences asked for with [`Request::Sentences`], or `None` if the section is not
    /// the one drawn last (or is a fixed page, which has no text).
    Sentences {
        section: usize,
        sentences: Option<Vec<Sentence>>,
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
    /// The style it was drawn in.
    pub style: PageStyle,
    /// The picture: as wide as the window, and as tall unless the section ends sooner.
    pub picture: RgbImage,
    /// The outlines of the section's highlights.
    pub marks: Vec<Mark>,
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
    /// An EPUB, and its chapter last laid out, with the style it was laid out in (boxed, as a
    /// laid-out page is large and the other variant small).
    Flowing(
        Book<std::io::BufReader<std::fs::File>>,
        Option<(usize, PageStyle, Box<LaidOutPage>)>,
    ),
    /// A PDF or comic, and its page last drawn: its index, the picture of all of it, and its
    /// text once it has been needed.
    Fixed(
        Box<dyn PagedBook>,
        Option<(usize, RgbImage, Option<FixedText>)>,
    ),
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

    /// How much of the book each section is: an EPUB page's size in bytes, or 1 for each page
    /// of a fixed book.
    fn weights(&mut self) -> Vec<u64> {
        match self {
            Self::Flowing(book, _) => book.spine_sizes(),
            Self::Fixed(book, _) => vec![1; book.page_count()],
        }
    }

    /// Whether the book's sections carry text to search and mark.
    fn has_text(&self) -> bool {
        match self {
            Self::Flowing(..) => true,
            Self::Fixed(book, _) => book.has_text(),
        }
    }

    /// The first [`MAX_HITS`] matches of `query`.
    fn search(&mut self, query: &str) -> Result<Vec<SearchHit>, FormatError> {
        let mut hits = match self {
            Self::Flowing(book, _) => book.search(query)?,
            Self::Fixed(book, _) => book.search(query)?,
        };
        hits.truncate(MAX_HITS);
        Ok(hits)
    }

    /// The text of the fixed page `section`, if it is the page last drawn, with the size of its
    /// picture (width and height in pixels); its text is read the first time it is needed.
    fn fixed_text(&mut self, section: usize) -> Option<(&FixedText, [f32; 2])> {
        let Self::Fixed(book, Some((shown, picture, text))) = self else {
            return None;
        };
        if *shown != section {
            return None;
        }
        // A page whose text cannot be read is taken to have none.
        let text = text.get_or_insert_with(|| book.page_text(section).unwrap_or_default());
        // Picture sizes are far below f32's exact range.
        #[expect(clippy::cast_precision_loss, reason = "see above")]
        let size = [picture.width() as f32, picture.height() as f32];
        Some((text, size))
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
            Self::Flowing(_, Some((shown, _, page))) if *shown == section => {
                if let Some(place) = page.place_at(scroll) {
                    return (Anchor::Text(place.path), place.excerpt);
                }
                page.content_height()
            }
            Self::Fixed(_, Some((shown, page, _))) if *shown == section => page.height(),
            Self::Flowing(..) | Self::Fixed(..) => return (Anchor::Top, String::new()),
        };
        // Heights and offsets are far below f32's exact range.
        #[expect(clippy::cast_precision_loss, reason = "see above")]
        let fraction = scroll as f32 / height.max(1) as f32;
        (Anchor::Fraction(fraction), String::new())
    }

    /// The sentences of `section` from the one at the top of the view `scroll` device pixels
    /// down, if it is the section last drawn and is flowing text.
    fn sentences(&self, section: usize, scroll: u32) -> Option<Vec<Sentence>> {
        match self {
            Self::Flowing(_, Some((shown, _, page))) if *shown == section => {
                let from = page.place_at(scroll).map(|place| place.path);
                Some(page.sentences(from.as_deref()))
            }
            Self::Flowing(..) | Self::Fixed(..) => None,
        }
    }

    /// The text of `section` between `from` and `to`, if it is the section last drawn and shows
    /// text there.
    fn select(&mut self, section: usize, from: [f32; 2], to: [f32; 2]) -> Option<Selection> {
        match self {
            Self::Flowing(_, Some((shown, _, page))) if *shown == section => page.select(from, to),
            Self::Flowing(..) => None,
            Self::Fixed(..) => {
                let (text, size) = self.fixed_text(section)?;
                text.select(from, to, size)
            }
        }
    }

    /// The outlines of the ranges of `highlights` in `section`, if it is the section last
    /// drawn and shows text.
    fn marks(&mut self, section: usize, highlights: &[Range]) -> Vec<Mark> {
        let ranges = highlights.iter().filter(|range| range.section == section);
        let mut marks = Vec::new();
        match self {
            Self::Flowing(_, Some((shown, _, page))) if *shown == section => {
                for range in ranges {
                    let rects = page.outline_range(&range.start, &range.end);
                    marks.extend(rects.into_iter().map(|rect| (range.id, rect)));
                }
            }
            Self::Flowing(..) => {}
            Self::Fixed(..) => {
                if let Some((text, size)) = self.fixed_text(section) {
                    for range in ranges {
                        let rects = text.outline(&range.start, &range.end, size);
                        marks.extend(rects.into_iter().map(|rect| (range.id, rect)));
                    }
                }
            }
        }
        marks
    }

    /// Draw `view`, reusing the section last drawn if it is the same one; its highlights' outlines
    /// come from `highlights`.
    fn draw(&mut self, view: &View, highlights: &[Range]) -> Result<Drawn, FormatError> {
        let window = view.window;
        match self {
            Self::Flowing(book, current) => {
                // A page is laid out anew in a new style (see `LaidOutPage::new`).
                let mut page = match current.take() {
                    Some((section, style, mut page))
                        if section == view.section && style == view.style =>
                    {
                        page.resize(window);
                        page
                    }
                    _ => Box::new(book.lay_out(view.section, window, &view.style)?),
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
                *current = Some((view.section, view.style, page));
                Ok(Drawn {
                    section: view.section,
                    asked: view.scroll.clone(),
                    scroll,
                    height,
                    window,
                    style: view.style,
                    picture,
                    marks: self.marks(view.section, highlights),
                })
            }
            Self::Fixed(book, current) => {
                // The page is drawn whole once for each width; scrolling only crops it.
                let (page, mut text) = match current.take() {
                    Some((section, page, text))
                        if section == view.section && page.width() == window.width =>
                    {
                        (page, text)
                    }
                    // The same page at a new width keeps its text.
                    Some((section, _, text)) if section == view.section => {
                        (book.draw_page(view.section, window.width)?, text)
                    }
                    _ => (book.draw_page(view.section, window.width)?, None),
                };
                let height = page.height();
                // A match or a place is found in the page's text, read now if it was not yet (a
                // page whose text cannot be read has none), as a share of the page's height.
                if text.is_none() && matches!(view.scroll, Scroll::Match { .. } | Scroll::Place(_))
                {
                    text = Some(book.page_text(view.section).unwrap_or_default());
                }
                let found = match (&view.scroll, &text) {
                    (Scroll::Match { query, occurrence }, Some(text)) => {
                        text.match_top(query, *occurrence)
                    }
                    (Scroll::Place(place), Some(text)) => text.place_top(place),
                    _ => None,
                };
                let scroll = view.scroll.offset_in(height, window.height, |_| {
                    // Pixel heights are far below f32's exact range; the result is a small
                    // non-negative number of pixels.
                    #[expect(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        clippy::cast_precision_loss,
                        reason = "see above"
                    )]
                    found.map(|top| (top * height as f32).max(0.0) as u32)
                });
                let rows = window.height.min(height - scroll);
                let picture =
                    image::imageops::crop_imm(&page, 0, scroll, page.width(), rows).to_image();
                *current = Some((view.section, page, text));
                Ok(Drawn {
                    section: view.section,
                    asked: view.scroll.clone(),
                    scroll,
                    height,
                    window,
                    style: view.style,
                    picture,
                    marks: self.marks(view.section, highlights),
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
    let text = book.has_text();
    let contents = book.contents();
    let weights = book.weights();
    if !channels.send(Reply::Opened {
        sections,
        layout,
        text,
        contents,
        weights,
    }) {
        return;
    }
    let mut highlights = Vec::new();
    // The section last drawn, whose highlights are outlined anew when they change.
    let mut drawn = None;
    // `recv` waits for the next request; the window closing its end ends the loop.
    while let Ok(first) = channels.requests.recv() {
        // Searches and questions are answered in order; of the views and selections asked for
        // meanwhile, only the latest matters, so it alone is drawn or chosen.
        let (mut view, mut select, mut remark) = (None, None, false);
        for request in std::iter::once(first).chain(channels.requests.try_iter()) {
            match request {
                Request::Show(asked) => view = Some(asked),
                Request::Select { section, from, to } => select = Some((section, from, to)),
                Request::Highlights(ranges) => {
                    highlights = ranges;
                    remark = true;
                }
                Request::Search(query) => {
                    let reply = book.search(&query).map_or_else(
                        |error| Reply::Failed(error.to_string()),
                        |hits| Reply::Found { query, hits },
                    );
                    if !channels.send(reply) {
                        return;
                    }
                }
                Request::Sentences { section, scroll } => {
                    let sentences = book.sentences(section, scroll);
                    if !channels.send(Reply::Sentences { section, sentences }) {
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
        if let Some(view) = view {
            let reply = match book.draw(&view, &highlights) {
                Ok(picture) => {
                    drawn = Some(picture.section);
                    Reply::Drawn(picture)
                }
                Err(error) => Reply::Failed(error.to_string()),
            };
            if !channels.send(reply) {
                return;
            }
        } else if let Some(section) = drawn.filter(|_| remark) {
            let marks = book.marks(section, &highlights);
            if !channels.send(Reply::Marked { section, marks }) {
                return;
            }
        }
        if let Some((section, from, to)) = select {
            let selection = book.select(section, from, to);
            if !channels.send(Reply::Selected { section, selection }) {
                return;
            }
        }
    }
}
