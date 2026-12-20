//! The e-book reader: a window showing a book a section at a time and scrolling through it. An
//! EPUB's sections are laid out to fit the window, like Calibre's viewer in flow mode; the pages
//! of a PDF or comic are drawn to the window's width.
//!
//! Laying out and drawing pages takes milliseconds to tens of milliseconds, too long for the
//! frame loop, so a worker thread (see [`worker`]) owns the open book and does both. The window sends it what it
//! wants to see (a section, a scroll position, the window's size) and shows the latest picture it
//! sends back, shifted to the wanted position until the next one arrives, so scrolling stays
//! smooth.
//!
//! Bookmarks and highlights are kept in LoreForge's own database (see [`Annotations`]) as places
//! in the text that survive laying the book out again, so they stay put at any window or text
//! size.

mod highlights;
mod progress;
mod settings;
mod speech;
mod worker;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;

use eframe::egui::{
    self, Color32, ColorImage, Key, Rect, Sense, TextureHandle, TextureOptions, Ui,
    ViewportBuilder, ViewportId, pos2,
};
use loreforge_core::library::calibre::{
    Annotations, Bookmark, BookmarkId, Highlight, LibraryError,
};
use loreforge_core::library::model::Book;
use loreforge_formats::render::{PageStyle, SearchHit, Window};
use loreforge_formats::toc::{Anchor, TocEntry};

use self::highlights::{Chosen, Drag, Editing};
use self::progress::{Progress, Purpose};
pub use self::settings::ReaderSettings;
use self::settings::TEXT_SCALES;
use self::speech::{Speech, Voice};
use self::worker::{Channels, Drawn, Layout, MAX_HITS, Mark, Reply, Request, Scroll, View};

/// How far one line of the scroll wheel or an arrow key moves, in points.
const LINE_STEP: f32 = 40.0;
/// How much of the window a page turn keeps in view, so the reader does not lose their place.
const PAGE_OVERLAP: f32 = 0.1;
/// Ctrl+F (Cmd+F on a Mac): put the cursor in the search box.
const FIND: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::F);
/// How wide the search box is, in points.
const SEARCH_WIDTH: f32 = 160.0;
/// How far each level of the table of contents is indented, in points.
const CONTENTS_INDENT: f32 = 14.0;
/// The formats the reader opens, in the order it prefers them when a book has several.
const READABLE_FORMATS: [&str; 5] = ["EPUB", "PDF", "CBZ", "CBR", "CB7"];

/// The format the reader would open `book` in, if it has one the reader can show.
///
/// # Arguments
///
/// * `book` - A book from the library.
#[must_use]
pub fn readable_format(book: &Book) -> Option<&'static str> {
    READABLE_FORMATS.into_iter().find(|format| {
        book.files
            .iter()
            .any(|file| file.format.eq_ignore_ascii_case(format))
    })
}

/// The reader window for one book.
#[derive(Debug)]
pub struct Reader {
    /// The book's title, for the window's title bar.
    title: String,
    /// The window's identity, so egui keeps its state between frames.
    viewport: ViewportId,
    /// Sends requests to the worker.
    requests: Sender<Request>,
    /// Receives the worker's replies.
    replies: Receiver<Reply>,
    /// How many sections the book has and how they are shaped, once it is open.
    sections: Option<(usize, Layout)>,
    /// Whether the book's pages carry text to search and mark (an EPUB's or a PDF's do).
    has_text: bool,
    /// The book's table of contents, once it is open.
    contents: Vec<TocEntry>,
    /// What is shown beside the page, if anything.
    side: Option<Side>,
    /// Where the book's bookmarks are kept, if they can be.
    annotations: Option<Annotations>,
    /// The book's bookmarks, in the order they were made.
    bookmarks: Vec<Bookmark>,
    /// The bookmark being renamed, if one is.
    renaming: Option<Renaming>,
    /// Why the worker was asked where views are, in the order it was asked.
    locating: VecDeque<Purpose>,
    /// How far through the book the reader is, and what of it was saved.
    progress: Progress,
    /// The book's highlights, in reading order.
    highlights: Vec<Highlight>,
    /// The text chosen on the page, if any.
    chosen: Option<Chosen>,
    /// The drag choosing text, while the pointer is held down.
    drag: Option<Drag>,
    /// The highlight whose note is being written, if one is.
    editing: Option<Editing>,
    /// Why the last change to the bookmarks or highlights failed, if it did.
    bookmark_error: Option<String>,
    /// The text in the search box.
    search_query: String,
    /// The last search, while its results are shown.
    search: Option<Search>,
    /// The section shown.
    section: usize,
    /// Where in the section, as last asked for.
    scroll: Scroll,
    /// How the text is shown.
    settings: ReaderSettings,
    /// The voice that reads aloud, once reading aloud has been asked for.
    voice: Option<Box<dyn Voice>>,
    /// The book being read aloud, while it is.
    speech: Option<Speech>,
    /// Why reading aloud stopped or could not start, if it did.
    speech_error: Option<String>,
    /// The latest picture and what it shows.
    page: Option<Page>,
    /// The view last sent to the worker.
    requested: Option<View>,
    /// Why the book cannot be shown, if it cannot.
    error: Option<String>,
    /// Whether the window is still open.
    open: bool,
}

/// What can be shown beside the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    /// The table of contents.
    Contents,
    /// The bookmarks.
    Bookmarks,
    /// The highlights and their notes.
    Highlights,
}

/// A bookmark being renamed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Renaming {
    /// The bookmark.
    id: BookmarkId,
    /// Its new name so far.
    name: String,
    /// Whether its field has been given the cursor yet.
    focused: bool,
}

/// What the reader asked for in the bookmarks panel this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BookmarkAction {
    /// Make a bookmark where the reader is.
    Add,
    /// Go to the bookmark at this index.
    Go(usize),
    /// Start renaming the bookmark at this index.
    Rename(usize),
    /// Save the new name of the bookmark being renamed.
    SaveName,
    /// Stop renaming without saving.
    CancelRename,
    /// Remove the bookmark at this index.
    Remove(usize),
}

/// A search and its results.
#[derive(Debug)]
struct Search {
    /// What was searched for.
    query: String,
    /// The matches, once the worker has found them.
    hits: Option<Vec<SearchHit>>,
    /// The match last chosen.
    chosen: Option<usize>,
}

/// The latest picture, and what it shows.
struct Page {
    /// The picture, uploaded to the GPU.
    texture: TextureHandle,
    /// What it shows.
    shown: Shown,
    /// The outlines of the highlights in the section it shows.
    marks: Vec<Mark>,
}

// Written by hand because `TextureHandle` does not implement `Debug`.
impl std::fmt::Debug for Page {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Page")
            .field("shown", &self.shown)
            .finish_non_exhaustive()
    }
}

/// What the latest picture shows.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shown {
    /// Position in the spine.
    section: usize,
    /// Where it was drawn from, in device pixels.
    scroll: u32,
    /// The section's height in device pixels.
    height: u32,
    /// The window it was drawn for.
    window: Window,
    /// The style it was drawn in.
    style: PageStyle,
}

impl Reader {
    /// A reader for the book at `path`, opening it on a worker thread.
    ///
    /// # Arguments
    ///
    /// * `path` - The book file: an EPUB, PDF, CBZ, CBR or CB7, told by its extension.
    /// * `title` - The book's title, shown in the window's title bar.
    /// * `annotations` - Where the file's bookmarks are kept, or `None` if they cannot be.
    /// * `settings` - How the text is shown; see [`Self::settings`] for how it was left.
    /// * `ctx` - The application's egui context, redrawn whenever a page is ready.
    ///
    /// # Errors
    ///
    /// Returns an error if the worker thread cannot be started.
    pub fn open(
        path: PathBuf,
        title: &str,
        annotations: Option<Annotations>,
        settings: ReaderSettings,
        ctx: &egui::Context,
    ) -> std::io::Result<Self> {
        let (requests, worker_requests) = channel();
        let (worker_replies, replies) = channel();
        let channels = Channels {
            requests: worker_requests,
            replies: worker_replies,
            ctx: ctx.clone(),
        };
        // `move` hands `path` and `channels` to the new thread, which owns them from then on.
        thread::Builder::new()
            .name("reader".to_owned())
            .spawn(move || worker::work(&path, &channels))?;
        let saved = annotations
            .as_ref()
            .map(|annotations| -> Result<_, LibraryError> {
                Ok((
                    annotations.bookmarks()?,
                    annotations.highlights()?,
                    annotations.reading_position()?,
                ))
            });
        let ((bookmarks, mut highlights, position), bookmark_error) = match saved {
            Some(Ok(saved)) => (saved, None),
            Some(Err(error)) => (
                (Vec::new(), Vec::new(), None),
                Some(format!(
                    "Could not read the bookmarks and highlights: {}",
                    crate::library::describe(&error)
                )),
            ),
            None => ((Vec::new(), Vec::new(), None), None),
        };
        highlights::sort(&mut highlights);
        // The book opens where reading stopped, or at its start.
        let (section, scroll) = position.map_or((0, Scroll::Offset(0)), |position| {
            (
                position.section,
                Scroll::to(&Anchor::decode(&position.anchor)),
            )
        });
        let reader = Self {
            title: title.to_owned(),
            viewport: ViewportId::from_hash_of(("reader", title)),
            requests,
            replies,
            sections: None,
            has_text: false,
            contents: Vec::new(),
            side: None,
            annotations,
            bookmarks,
            renaming: None,
            locating: VecDeque::new(),
            progress: Progress::default(),
            highlights,
            chosen: None,
            drag: None,
            editing: None,
            bookmark_error,
            search_query: String::new(),
            search: None,
            section,
            scroll,
            settings: settings.checked(),
            voice: None,
            speech: None,
            speech_error: None,
            page: None,
            requested: None,
            error: None,
            open: true,
        };
        reader.send_highlights();
        Ok(reader)
    }

    /// How the text is shown, as the reader last left it.
    #[must_use]
    pub const fn settings(&self) -> ReaderSettings {
        self.settings
    }

    /// Whether the window is still open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// How the book's sections are shaped, once it is open.
    fn layout(&self) -> Option<Layout> {
        self.sections.map(|(_, layout)| layout)
    }

    /// What the latest picture shows, if one has arrived.
    fn shown(&self) -> Option<Shown> {
        self.page.as_ref().map(|page| page.shown)
    }

    /// Show the reader's window for this frame.
    ///
    /// # Arguments
    ///
    /// * `ctx` - The application's egui context.
    pub fn show(&mut self, ctx: &egui::Context) {
        let builder = ViewportBuilder::default()
            .with_title(format!("{} - LoreForge", self.title))
            .with_inner_size([720.0, 900.0]);
        ctx.show_viewport_immediate(self.viewport, builder, |ui, _class| {
            if ui.ctx().input(|input| input.viewport().close_requested()) {
                self.open = false;
            }
            self.receive(ui.ctx());
            self.keep_progress(ui.ctx());
            self.keep_reading_aloud(ui.ctx());
            egui::Panel::top("reader_toolbar").show(ui, |ui| self.toolbar(ui));
            if let Some(side) = self.side {
                egui::Panel::left("reader_side")
                    .resizable(true)
                    .default_size(240.0)
                    .show(ui, |ui| match side {
                        Side::Contents => self.contents_panel(ui),
                        Side::Bookmarks => self.bookmarks_panel(ui),
                        Side::Highlights => self.highlights_panel(ui),
                    });
            }
            if self.search.is_some() {
                egui::Panel::right("reader_search")
                    .resizable(true)
                    .default_size(280.0)
                    .show(ui, |ui| self.search_panel(ui));
            }
            // Fixed pages may not fill the window; what is left is the theme's backdrop.
            let fill = match self.layout() {
                Some(Layout::Fixed) => ui.visuals().extreme_bg_color,
                Some(Layout::Flowing) | None => Color32::WHITE,
            };
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(fill))
                .show(ui, |ui| self.page_area(ui));
        });
    }

    /// The controls above the page.
    fn toolbar(&mut self, ui: &mut Ui) {
        // Wrapped, so a narrow window shows every control on a second row.
        ui.horizontal_wrapped(|ui| {
            self.side_button(ui, Side::Contents, !self.contents.is_empty());
            self.side_button(ui, Side::Bookmarks, self.annotations.is_some());
            // Only flowing text can be highlighted; fixed pages are pictures.
            let text = self.annotations.is_some() && self.has_text;
            self.side_button(ui, Side::Highlights, text);
            let (sections, layout) = self.sections.unwrap_or((0, Layout::Flowing));
            let noun = match layout {
                Layout::Flowing => "chapter",
                Layout::Fixed => "page",
            };
            let previous = egui::Button::new(format!("Previous {noun}"));
            if ui.add_enabled(self.section > 0, previous).clicked() {
                self.previous_section(Scroll::Offset(0));
            }
            let next = egui::Button::new(format!("Next {noun}"));
            if ui.add_enabled(self.section + 1 < sections, next).clicked() {
                self.next_section();
            }
            if sections > 0 {
                let noun = match layout {
                    Layout::Flowing => "Chapter",
                    Layout::Fixed => "Page",
                };
                ui.label(format!("{noun} {} of {sections}", self.section + 1));
            }
            if let Some(fraction) = self.fraction_read() {
                ui.label(format!("{:.0}%", fraction * 100.0))
                    .on_hover_text("How far through the book this is");
            }
            if self.has_text {
                ui.separator();
                self.search_box(ui);
            }
            // Only flowing text can be restyled or read aloud; fixed pages are pictures.
            if layout == Layout::Flowing {
                ui.separator();
                if ui.button("Smaller text").clicked() {
                    self.set_text_scale(self.settings.text_scale / 1.1);
                }
                if ui.button("Larger text").clicked() {
                    self.set_text_scale(self.settings.text_scale * 1.1);
                }
                ui.menu_button("Appearance", |ui| self.settings.menu(ui));
                ui.separator();
                let label = if self.reading_aloud() {
                    "Stop reading"
                } else {
                    "Read aloud"
                };
                if ui
                    .add_enabled(self.can_read_aloud(), egui::Button::new(label))
                    .on_hover_text("Read the book aloud from the top of the page")
                    .clicked()
                {
                    self.toggle_reading_aloud();
                }
                if let Some(error) = &self.speech_error {
                    ui.colored_label(Color32::DARK_RED, error);
                }
            }
            ui.separator();
            if ui.button("Close").clicked() {
                self.open = false;
            }
        });
    }

    /// The toolbar button that shows or hides `side` beside the page, usable when `enabled`.
    fn side_button(&mut self, ui: &mut Ui, side: Side, enabled: bool) {
        let label = match side {
            Side::Contents => "Contents",
            Side::Bookmarks => "Bookmarks",
            Side::Highlights => "Highlights",
        };
        let shown = self.side == Some(side);
        if ui
            .add_enabled(enabled, egui::Button::selectable(shown, label))
            .clicked()
        {
            self.side = if shown { None } else { Some(side) };
        }
    }

    /// The search box and its button; Enter or the button searches, Ctrl+F puts the cursor in
    /// the box.
    fn search_box(&mut self, ui: &mut Ui) {
        let field = ui.add(
            egui::TextEdit::singleline(&mut self.search_query)
                .hint_text("Find in book")
                .desired_width(SEARCH_WIDTH),
        );
        if ui.input_mut(|input| input.consume_shortcut(&FIND)) {
            field.request_focus();
        }
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        if (ui.button("Find").clicked() || entered) && !self.search_query.trim().is_empty() {
            let query = self.search_query.trim().to_owned();
            // As for views, a failed send means the worker is gone and nothing more happens.
            let _ = self.requests.send(Request::Search(query.clone()));
            self.search = Some(Search {
                query,
                hits: None,
                chosen: None,
            });
        }
    }

    /// The search's results: each match's context under the title of the part of the book it
    /// is in; choosing one goes there.
    fn search_panel(&mut self, ui: &mut Ui) {
        let Some(search) = &self.search else {
            return;
        };
        let mut close = false;
        let mut chosen = None;
        ui.horizontal(|ui| {
            let summary = match &search.hits {
                None => format!("Searching for \"{}\"", search.query),
                Some(hits) if hits.len() >= MAX_HITS => {
                    format!("The first {MAX_HITS} matches for \"{}\"", search.query)
                }
                Some(hits) if hits.len() == 1 => format!("1 match for \"{}\"", search.query),
                Some(hits) => format!("{} matches for \"{}\"", hits.len(), search.query),
            };
            ui.label(summary);
            close = ui.button("Close results").clicked();
        });
        ui.separator();
        if let Some(hits) = &search.hits {
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    for (index, hit) in hits.iter().enumerate() {
                        ui.label(egui::RichText::new(self.section_title(hit.section)).weak());
                        let button = egui::Button::selectable(
                            search.chosen == Some(index),
                            hit.snippet.as_str(),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap);
                        if ui.add(button).clicked() {
                            chosen = Some(index);
                        }
                    }
                });
        } else {
            ui.spinner();
        }
        if close {
            self.search = None;
        } else if let Some(index) = chosen {
            self.go_to_hit(index);
        }
    }

    /// Go to match `index` of the search shown.
    fn go_to_hit(&mut self, index: usize) {
        let Some(search) = &mut self.search else {
            return;
        };
        let Some(hit) = search.hits.as_ref().and_then(|hits| hits.get(index)) else {
            return;
        };
        let (section, occurrence) = (hit.section, hit.occurrence);
        let query = search.query.clone();
        search.chosen = Some(index);
        self.go_to_section(section, Scroll::Match { query, occurrence });
    }

    /// The title of the part of the book `section` is in: the last table of contents entry
    /// starting at or before it, else its number ("Chapter 3", or "Page 3" of a fixed book).
    fn section_title(&self, section: usize) -> String {
        self.contents
            .iter()
            .rev()
            .find(|entry| entry.location.section <= section && !entry.title.is_empty())
            .map_or_else(
                || {
                    let noun = match self.layout() {
                        Some(Layout::Fixed) => "Page",
                        Some(Layout::Flowing) | None => "Chapter",
                    };
                    format!("{noun} {}", section + 1)
                },
                |entry| entry.title.clone(),
            )
    }

    /// The table of contents, each entry indented by its depth and leading to its place; the
    /// entry for the section shown (the last one starting at or before it) is marked.
    fn contents_panel(&mut self, ui: &mut Ui) {
        let current = self
            .contents
            .iter()
            .rposition(|entry| entry.location.section <= self.section);
        let mut chosen = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for (index, entry) in self.contents.iter().enumerate() {
                    ui.horizontal(|ui| {
                        // Depths are small, far below f32's exact range.
                        #[expect(clippy::cast_precision_loss, reason = "see above")]
                        ui.add_space(entry.depth as f32 * CONTENTS_INDENT);
                        let title = if entry.title.is_empty() {
                            "(untitled)"
                        } else {
                            &entry.title
                        };
                        if ui.selectable_label(current == Some(index), title).clicked() {
                            chosen = Some(index);
                        }
                    });
                }
            });
        if let Some(entry) = chosen.and_then(|index| self.contents.get(index)) {
            let location = entry.location.clone();
            self.go_to_section(location.section, Scroll::to(&location.anchor));
        }
    }

    /// The bookmarks: a button to make one where the reader is, then each under the title of
    /// the part of the book it is in, leading there, with buttons to rename or remove it.
    fn bookmarks_panel(&mut self, ui: &mut Ui) {
        let mut action = None;
        let here = self
            .shown()
            .is_some_and(|shown| shown.section == self.section);
        if ui
            .add_enabled(
                here && !self.locating.contains(&Purpose::Bookmark),
                egui::Button::new("Add bookmark"),
            )
            .clicked()
        {
            action = Some(BookmarkAction::Add);
        }
        if let Some(error) = &self.bookmark_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        ui.separator();
        if self.bookmarks.is_empty() {
            ui.weak("No bookmarks yet.");
        }
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for (index, bookmark) in self.bookmarks.iter().enumerate() {
                    // The part of the book it is in, unless the bookmark is named after it.
                    let part = self.section_title(bookmark.section);
                    if part != bookmark.title {
                        ui.label(egui::RichText::new(part).weak());
                    }
                    match &mut self.renaming {
                        Some(renaming) if renaming.id == bookmark.id => {
                            action = rename_field(ui, renaming).or(action);
                        }
                        _ => {
                            let title = egui::Button::new(bookmark.title.as_str())
                                .frame(false)
                                .wrap_mode(egui::TextWrapMode::Wrap);
                            if ui.add(title).clicked() {
                                action = Some(BookmarkAction::Go(index));
                            }
                            ui.horizontal(|ui| {
                                if ui.small_button("Rename").clicked() {
                                    action = Some(BookmarkAction::Rename(index));
                                }
                                if ui.small_button("Remove").clicked() {
                                    action = Some(BookmarkAction::Remove(index));
                                }
                            });
                        }
                    }
                    ui.add_space(4.0);
                }
            });
        if let Some(action) = action {
            self.act_on_bookmark(action);
        }
    }

    /// Carry out what the reader asked for in the bookmarks panel.
    fn act_on_bookmark(&mut self, action: BookmarkAction) {
        match action {
            BookmarkAction::Add => {
                let scroll = self
                    .shown()
                    .filter(|shown| shown.section == self.section)
                    .map_or(0, |shown| shown.scroll);
                self.locate(Purpose::Bookmark, (self.section, scroll));
            }
            BookmarkAction::Go(index) => {
                if let Some(bookmark) = self.bookmarks.get(index) {
                    let scroll = Scroll::to(&Anchor::decode(&bookmark.anchor));
                    self.go_to_section(bookmark.section, scroll);
                }
            }
            BookmarkAction::Rename(index) => {
                self.renaming = self.bookmarks.get(index).map(|bookmark| Renaming {
                    id: bookmark.id,
                    name: bookmark.title.clone(),
                    focused: false,
                });
            }
            BookmarkAction::SaveName => {
                let Some(Renaming { id, name, .. }) = self.renaming.take() else {
                    return;
                };
                let name = name.trim();
                if name.is_empty() {
                    return;
                }
                if self
                    .store(|annotations| annotations.rename_bookmark(id, name))
                    .is_some()
                    && let Some(bookmark) =
                        self.bookmarks.iter_mut().find(|bookmark| bookmark.id == id)
                {
                    name.clone_into(&mut bookmark.title);
                }
            }
            BookmarkAction::CancelRename => self.renaming = None,
            BookmarkAction::Remove(index) => {
                let Some(id) = self.bookmarks.get(index).map(|bookmark| bookmark.id) else {
                    return;
                };
                if self
                    .store(|annotations| annotations.remove_bookmark(id))
                    .is_some()
                {
                    self.bookmarks.retain(|bookmark| bookmark.id != id);
                }
            }
        }
    }

    /// Make a bookmark at `anchor` in `section`, named by `excerpt`, the text there, or else by
    /// the section.
    fn add_bookmark(&mut self, section: usize, anchor: &Anchor, excerpt: &str) {
        let title = if !excerpt.is_empty() {
            excerpt.to_owned()
        } else if self.layout() == Some(Layout::Fixed) {
            format!("Page {}", section + 1)
        } else {
            self.section_title(section)
        };
        if let Some(bookmark) =
            self.store(|annotations| annotations.add_bookmark(section, &anchor.encode(), &title))
        {
            self.bookmarks.push(bookmark);
            self.side = Some(Side::Bookmarks);
        }
    }

    /// Change the saved bookmarks or highlights with `change`, noting why if it fails.
    ///
    /// # Returns
    ///
    /// What `change` gave, or `None` if it failed or there is nowhere to keep bookmarks.
    fn store<T>(
        &mut self,
        change: impl FnOnce(&Annotations) -> Result<T, LibraryError>,
    ) -> Option<T> {
        let result = change(self.annotations.as_ref()?);
        match result {
            Ok(value) => {
                self.bookmark_error = None;
                Some(value)
            }
            Err(error) => {
                let message = crate::library::describe(&error);
                tracing::warn!(%message, "could not save a bookmark or highlight");
                self.bookmark_error = Some(format!("Could not save the change: {message}"));
                None
            }
        }
    }

    /// The page itself, with the keys and scrolling that move through the book.
    fn page_area(&mut self, ui: &mut Ui) {
        if let Some(error) = &self.error {
            ui.colored_label(
                Color32::DARK_RED,
                format!("This book cannot be shown: {error}"),
            );
            return;
        }
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let pixels_per_point = ui.ctx().pixels_per_point();
        let window = window_for(rect, pixels_per_point, self.settings.text_scale);
        if window.width == 0 || window.height == 0 {
            return;
        }
        self.handle_input(ui, &response, window);
        self.choose_text(ui, &response, rect, window);
        if self.sections.is_some() {
            self.request(window);
        }
        self.paint(ui, rect, window);
        self.selection_popup(ui, rect, window);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Document, true, "Book page"));
    }

    /// Take the worker's replies, keeping the latest picture.
    fn receive(&mut self, ctx: &egui::Context) {
        loop {
            match self.replies.try_recv() {
                Ok(Reply::Opened {
                    sections,
                    layout,
                    text,
                    contents,
                    weights,
                }) => {
                    self.sections = Some((sections, layout));
                    self.has_text = text;
                    self.contents = contents;
                    self.progress = Progress::new(&weights);
                    // A place saved in a book that has since lost sections is not there.
                    if self.section >= sections {
                        self.go_to_section(0, Scroll::Offset(0));
                    }
                }
                Ok(Reply::Drawn(drawn)) => {
                    let Drawn {
                        section,
                        asked,
                        scroll,
                        height,
                        window,
                        style,
                        picture,
                        marks,
                    } = drawn;
                    let size = [picture.width() as usize, picture.height() as usize];
                    let image = ColorImage::from_rgb(size, picture.as_raw());
                    let shown = Shown {
                        section,
                        scroll,
                        height,
                        window,
                        style,
                    };
                    // The worker settles "the end", a fragment or a fraction into an offset; keep
                    // it, so later moves start where the reader really is. The view asked for is
                    // updated too, as it is now drawn: asking again would draw it twice.
                    if section == self.section
                        && asked == self.scroll
                        && !matches!(asked, Scroll::Offset(_))
                    {
                        self.scroll = Scroll::Offset(scroll);
                        if let Some(view) = &mut self.requested {
                            view.scroll = Scroll::Offset(scroll);
                        }
                    }
                    // Text chosen in another section or layout is outlined where it no longer is.
                    if self.page.as_ref().is_some_and(|page| {
                        (page.shown.section, page.shown.window) != (section, window)
                    }) {
                        self.chosen = None;
                    }
                    if let Some(page) = &mut self.page {
                        page.texture.set(image, TextureOptions::LINEAR);
                        page.shown = shown;
                        page.marks = marks;
                    } else {
                        let texture =
                            ctx.load_texture("reader-page", image, TextureOptions::LINEAR);
                        self.page = Some(Page {
                            texture,
                            shown,
                            marks,
                        });
                    }
                    self.follow_spoken();
                }
                Ok(Reply::Found { query, hits }) => {
                    if let Some(search) =
                        self.search.as_mut().filter(|search| search.query == query)
                    {
                        search.hits = Some(hits);
                    }
                }
                Ok(Reply::Located {
                    section,
                    anchor,
                    excerpt,
                }) => self.located(section, &anchor, &excerpt),
                Ok(Reply::Marked { section, marks }) => {
                    if let Some(page) = self
                        .page
                        .as_mut()
                        .filter(|page| page.shown.section == section)
                    {
                        page.marks = marks;
                    }
                    self.follow_spoken();
                }
                Ok(Reply::Sentences { section, sentences }) => {
                    self.take_sentences(section, sentences);
                }
                Ok(Reply::Selected { section, selection }) => {
                    // A selection that arrives after the reader moved on is no longer wanted.
                    if section == self.section && self.drag.is_some() {
                        self.chosen = selection.map(|selection| Chosen { section, selection });
                    }
                }
                Ok(Reply::Failed(error)) => self.error = Some(error),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return,
            }
        }
    }

    /// Move through the book with the scroll wheel and the keyboard.
    fn handle_input(&mut self, ui: &Ui, response: &egui::Response, window: Window) {
        let pixels_per_point = ui.ctx().pixels_per_point();
        // Window heights are far below f32's exact range.
        #[expect(clippy::cast_precision_loss, reason = "see above")]
        let page_step = window.height as f32 * (1.0 - PAGE_OVERLAP);
        let line_step = LINE_STEP * pixels_per_point;
        // Keys typed into the search box are not for turning pages.
        if ui.ctx().egui_wants_keyboard_input() {
            if response.hovered() {
                let wheel = ui.ctx().input(|input| input.smooth_scroll_delta.y);
                if wheel != 0.0 {
                    self.scroll_by(-wheel * pixels_per_point, page_step, window);
                }
            }
            return;
        }
        let (wheel, keys) = ui.ctx().input(|input| {
            let keys = [
                (Key::PageDown, page_step),
                (Key::Space, page_step),
                (Key::PageUp, -page_step),
                (Key::ArrowDown, line_step),
                (Key::ArrowUp, -line_step),
            ]
            .iter()
            .filter(|(key, _)| input.key_pressed(*key))
            .map(|(_, step)| *step)
            .sum::<f32>();
            let section_keys = (
                input.key_pressed(Key::ArrowRight),
                input.key_pressed(Key::ArrowLeft),
                input.key_pressed(Key::Home),
                input.key_pressed(Key::End),
            );
            (input.smooth_scroll_delta.y, (keys, section_keys))
        });
        let (steps, (next, previous, home, end)) = keys;
        // Wheel deltas are in points, downwards negative.
        let wheel = if response.hovered() {
            -wheel * pixels_per_point
        } else {
            0.0
        };
        if next {
            self.next_section();
        } else if previous {
            self.previous_section(Scroll::Offset(0));
        } else if home {
            self.scroll = Scroll::Offset(0);
        } else if end {
            self.scroll = Scroll::End;
        } else if steps != 0.0 || wheel != 0.0 {
            self.scroll_by(steps + wheel, page_step, window);
        }
    }

    /// Scroll by `delta` device pixels, turning to the next or previous section when a page turn
    /// (a step of at least `page_step`) goes past either end.
    fn scroll_by(&mut self, delta: f32, page_step: f32, window: Window) {
        let Some(shown) = self.shown().filter(|shown| shown.section == self.section) else {
            return;
        };
        let bottom = shown.height.saturating_sub(window.height);
        let current = match self.scroll {
            Scroll::Offset(offset) => offset.min(bottom),
            Scroll::End => bottom,
            // Not settled into an offset yet: move from where the picture shown was drawn.
            Scroll::Fragment(_) | Scroll::Fraction(_) | Scroll::Match { .. } | Scroll::Place(_) => {
                shown.scroll
            }
        };
        let turns_page = delta.abs() >= page_step;
        if turns_page && delta > 0.0 && current >= bottom {
            self.next_section();
            return;
        }
        if turns_page && delta < 0.0 && current == 0 {
            self.previous_section(Scroll::End);
            return;
        }
        // Pixel offsets are far below f32's exact range and kept non-negative.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "see above"
        )]
        let target = (current as f32 + delta).clamp(0.0, bottom as f32).round() as u32;
        self.scroll = Scroll::Offset(target);
    }

    /// Turn to the next section, if there is one.
    fn next_section(&mut self) {
        if self
            .sections
            .is_some_and(|(sections, _)| self.section + 1 < sections)
        {
            self.go_to_section(self.section + 1, Scroll::Offset(0));
        }
    }

    /// Turn back to the previous section at `scroll`, if there is one.
    fn previous_section(&mut self, scroll: Scroll) {
        if self.section > 0 {
            self.go_to_section(self.section - 1, scroll);
        }
    }

    /// Show `section` at `scroll`.
    fn go_to_section(&mut self, section: usize, scroll: Scroll) {
        self.section = section;
        self.scroll = scroll;
    }

    /// Change the text size, keeping it within [`TEXT_SCALES`].
    fn set_text_scale(&mut self, scale: f32) {
        self.settings.text_scale = scale.clamp(TEXT_SCALES.0, TEXT_SCALES.1);
    }

    /// Ask the worker for the current view, if it differs from the last one asked for.
    fn request(&mut self, window: Window) {
        let view = View {
            section: self.section,
            scroll: self.scroll.clone(),
            window,
            style: self.settings.style(),
        };
        if self.requested.as_ref() != Some(&view) {
            // The worker only stops when the window drops its end, so sending cannot fail
            // while the reader exists unless the worker panicked; then nothing more is drawn.
            let _ = self.requests.send(Request::Show(view.clone()));
            self.requested = Some(view);
        }
    }

    /// Draw the latest picture into `rect`, shifted to the wanted scroll position.
    fn paint(&self, ui: &Ui, rect: Rect, window: Window) {
        let Some(Page { texture, shown, .. }) = &self.page else {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Opening…",
                egui::FontId::proportional(16.0),
                Color32::GRAY,
            );
            return;
        };
        let pixels_per_point = ui.ctx().pixels_per_point();
        let wanted = self.view_offset(*shown, window);
        // Pixel offsets are far below f32's exact range.
        #[expect(clippy::cast_precision_loss, reason = "see above")]
        let shift = (shown.scroll as f32 - wanted as f32) / pixels_per_point;
        let size = texture.resolution_vec2() / pixels_per_point;
        let top_left = pos2(rect.left(), rect.top() + shift);
        let painter = ui.painter().with_clip_rect(rect);
        painter.image(
            texture.id(),
            Rect::from_min_size(top_left, size),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        self.paint_marks(&painter, rect, wanted, pixels_per_point);
    }

    /// Where the picture `shown` is shown from, in device pixels from its section's top: the
    /// offset wanted, while the picture is of the section wanted.
    fn view_offset(&self, shown: Shown, window: Window) -> u32 {
        match self.scroll {
            Scroll::Offset(offset) if shown.section == self.section => {
                offset.min(shown.height.saturating_sub(window.height))
            }
            // A new section is being laid out: the old picture stays until it arrives.
            _ => shown.scroll,
        }
    }
}

/// A reader dropped without [`Reader::finish`] (the application closing, or another book opened
/// in its place) still saves where it was.
impl Drop for Reader {
    fn drop(&mut self) {
        self.stop_reading_aloud();
        let _ = self.finish();
    }
}

/// The field for renaming a bookmark; Enter or its button saves the name, Escape or its button
/// stops renaming.
fn rename_field(ui: &mut Ui, renaming: &mut Renaming) -> Option<BookmarkAction> {
    let field = ui.add(egui::TextEdit::singleline(&mut renaming.name).desired_width(f32::INFINITY));
    // The field takes the cursor when it appears, so the reader can type straight away.
    if !std::mem::replace(&mut renaming.focused, true) {
        field.request_focus();
    }
    let (enter, escape) = ui.input(|input| {
        (
            input.key_pressed(Key::Enter),
            input.key_pressed(Key::Escape),
        )
    });
    let mut action = None;
    ui.horizontal(|ui| {
        if ui.small_button("Save").clicked() || (field.lost_focus() && enter) {
            action = Some(BookmarkAction::SaveName);
        } else if ui.small_button("Cancel").clicked() || escape {
            action = Some(BookmarkAction::CancelRename);
        }
    });
    action
}

/// The worker's window for a page area of `rect` points: its size in device pixels, and a scale
/// of `text_scale` CSS pixels to the point (so a book's 16-pixel text is 16 points at 1).
fn window_for(rect: Rect, pixels_per_point: f32, text_scale: f32) -> Window {
    // Sizes are small and non-negative.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "see above"
    )]
    let device = |points: f32| (points * pixels_per_point).floor().max(0.0) as u32;
    Window {
        width: device(rect.width()),
        height: device(rect.height()),
        scale: pixels_per_point * text_scale,
    }
}

#[cfg(test)]
pub mod tests;

// The formats crate's builder of small PDFs, for the tests. (The path is relative to this
// file's folder, `src/`.)
#[cfg(test)]
#[allow(dead_code, reason = "the tests use only part of the shared builder")]
#[path = "../../../crates/loreforge-formats/tests/common/pdf.rs"]
mod pdf_builder;
