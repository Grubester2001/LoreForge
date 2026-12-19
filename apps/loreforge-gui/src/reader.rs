//! The e-book reader: a window showing an EPUB's pages, laid out to fit it and scrolled through
//! a chapter at a time, like Calibre's viewer in flow mode.
//!
//! Laying out and drawing pages takes milliseconds to tens of milliseconds, too long for the
//! frame loop, so a worker thread owns the open book and does both. The window sends it what it
//! wants to see (a chapter, a scroll position, the window's size) and shows the latest picture it
//! sends back, shifted to the wanted position until the next one arrives, so scrolling stays
//! smooth.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;

use eframe::egui::{
    self, Color32, ColorImage, Key, Rect, Sense, TextureHandle, TextureOptions, Ui,
    ViewportBuilder, ViewportId, pos2, vec2,
};
use image::RgbImage;
use loreforge_formats::epub::Book;
use loreforge_formats::render::{LaidOutPage, Window};

/// How far one line of the scroll wheel or an arrow key moves, in points.
const LINE_STEP: f32 = 40.0;
/// How much of the window a page turn keeps in view, so the reader does not lose their place.
const PAGE_OVERLAP: f32 = 0.1;
/// Smallest and largest text size, as a multiple of the default.
const TEXT_SCALES: (f32, f32) = (0.5, 3.0);

/// Where in a chapter to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scroll {
    /// This many device pixels from the top.
    Offset(u32),
    /// The end, as when turning back from the next chapter.
    End,
}

/// What the window wants the worker to draw.
#[derive(Debug, Clone, PartialEq)]
struct View {
    /// Position in the spine.
    chapter: usize,
    /// Where in the chapter.
    scroll: Scroll,
    /// The window's size and scale.
    window: Window,
}

/// What the worker sends back.
#[derive(Debug)]
enum Reply {
    /// The book is open, with this many chapters.
    Opened { chapters: usize },
    /// A view was drawn.
    Drawn(Drawn),
    /// The book or a chapter could not be read.
    Failed(String),
}

/// A drawn view.
#[derive(Debug)]
struct Drawn {
    /// Position in the spine.
    chapter: usize,
    /// Where it was drawn from, in device pixels from the chapter's top.
    scroll: u32,
    /// The chapter's height in device pixels.
    height: u32,
    /// The window it was drawn for.
    window: Window,
    /// The picture.
    picture: RgbImage,
}

/// The worker's ends of its channels to the window.
struct WorkerChannels {
    /// The views the window asks for.
    views: Receiver<View>,
    /// Where the replies go.
    replies: Sender<Reply>,
    /// The window's context, asked to redraw when a reply is sent.
    ctx: egui::Context,
}

impl WorkerChannels {
    /// Send `reply` and wake the window to show it. Returns `false` once the window is gone.
    fn send(&self, reply: Reply) -> bool {
        let sent = self.replies.send(reply).is_ok();
        self.ctx.request_repaint();
        sent
    }
}

/// Open the EPUB at `path` and draw the views the window asks for, until it closes its end of
/// either channel.
fn work(path: &std::path::Path, channels: &WorkerChannels) {
    let mut book = match Book::open(path) {
        Ok(book) => book,
        Err(error) => {
            channels.send(Reply::Failed(error.to_string()));
            return;
        }
    };
    if !channels.send(Reply::Opened {
        chapters: book.spine().len(),
    }) {
        return;
    }
    let mut current: Option<(usize, LaidOutPage)> = None;
    // `recv` waits for the next view; the window closing its end ends the loop.
    while let Ok(mut view) = channels.views.recv() {
        // Only the latest view matters: skip any the window sent while this one was drawn.
        while let Ok(later) = channels.views.try_recv() {
            view = later;
        }
        let page = match current.take() {
            Some((chapter, mut page)) if chapter == view.chapter => {
                page.resize(view.window);
                Ok(page)
            }
            _ => book.lay_out(view.chapter, view.window),
        };
        let reply = match page {
            Ok(mut page) => {
                let height = page.content_height();
                let bottom = height.saturating_sub(view.window.height);
                let scroll = match view.scroll {
                    Scroll::Offset(offset) => offset.min(bottom),
                    Scroll::End => bottom,
                };
                let picture = page.draw(scroll);
                current = Some((view.chapter, page));
                Reply::Drawn(Drawn {
                    chapter: view.chapter,
                    scroll,
                    height,
                    window: view.window,
                    picture,
                })
            }
            Err(error) => Reply::Failed(error.to_string()),
        };
        if !channels.send(reply) {
            return;
        }
    }
}

/// The reader window for one book.
#[derive(Debug)]
pub struct Reader {
    /// The book's title, for the window's title bar.
    title: String,
    /// The window's identity, so egui keeps its state between frames.
    viewport: ViewportId,
    /// Sends views to the worker.
    views: Sender<View>,
    /// Receives the worker's replies.
    replies: Receiver<Reply>,
    /// How many chapters the book has, once it is open.
    chapters: Option<usize>,
    /// The chapter shown.
    chapter: usize,
    /// Where in the chapter, as last asked for.
    scroll: Scroll,
    /// The text size, as a multiple of the default.
    text_scale: f32,
    /// The latest picture and what it shows.
    page: Option<Page>,
    /// The view last sent to the worker.
    requested: Option<View>,
    /// Why the book cannot be shown, if it cannot.
    error: Option<String>,
    /// Whether the window is still open.
    open: bool,
}

/// The latest picture, and what it shows.
struct Page {
    /// The picture, uploaded to the GPU.
    texture: TextureHandle,
    /// What it shows.
    shown: Shown,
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
    chapter: usize,
    /// Where it was drawn from, in device pixels.
    scroll: u32,
    /// The chapter's height in device pixels.
    height: u32,
    /// The window it was drawn for.
    window: Window,
}

impl Reader {
    /// A reader for the EPUB at `path`, opening it on a worker thread.
    ///
    /// # Arguments
    ///
    /// * `path` - The EPUB file.
    /// * `title` - The book's title, shown in the window's title bar.
    /// * `ctx` - The application's egui context, redrawn whenever a page is ready.
    ///
    /// # Errors
    ///
    /// Returns an error if the worker thread cannot be started.
    pub fn open(path: PathBuf, title: &str, ctx: &egui::Context) -> std::io::Result<Self> {
        let (views, worker_views) = channel();
        let (worker_replies, replies) = channel();
        let channels = WorkerChannels {
            views: worker_views,
            replies: worker_replies,
            ctx: ctx.clone(),
        };
        // `move` hands `path` and `channels` to the new thread, which owns them from then on.
        thread::Builder::new()
            .name("reader".to_owned())
            .spawn(move || work(&path, &channels))?;
        Ok(Self {
            title: title.to_owned(),
            viewport: ViewportId::from_hash_of(("reader", title)),
            views,
            replies,
            chapters: None,
            chapter: 0,
            scroll: Scroll::Offset(0),
            text_scale: 1.0,
            page: None,
            requested: None,
            error: None,
            open: true,
        })
    }

    /// Whether the window is still open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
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
            egui::Panel::top("reader_toolbar").show(ui, |ui| self.toolbar(ui));
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(Color32::WHITE))
                .show(ui, |ui| self.page_area(ui));
        });
    }

    /// The row of controls above the page.
    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let chapters = self.chapters.unwrap_or(0);
            if ui
                .add_enabled(self.chapter > 0, egui::Button::new("Previous chapter"))
                .clicked()
            {
                self.go_to_chapter(self.chapter - 1, Scroll::Offset(0));
            }
            if ui
                .add_enabled(
                    self.chapter + 1 < chapters,
                    egui::Button::new("Next chapter"),
                )
                .clicked()
            {
                self.go_to_chapter(self.chapter + 1, Scroll::Offset(0));
            }
            if chapters > 0 {
                ui.label(format!("Chapter {} of {chapters}", self.chapter + 1));
            }
            ui.separator();
            if ui.button("Smaller text").clicked() {
                self.set_text_scale(self.text_scale / 1.1);
            }
            if ui.button("Larger text").clicked() {
                self.set_text_scale(self.text_scale * 1.1);
            }
            ui.separator();
            if ui.button("Close").clicked() {
                self.open = false;
            }
        });
    }

    /// The page itself, with the keys and scrolling that move through the book.
    fn page_area(&mut self, ui: &mut Ui) {
        self.receive(ui.ctx());
        if let Some(error) = &self.error {
            ui.colored_label(
                Color32::DARK_RED,
                format!("This book cannot be shown: {error}"),
            );
            return;
        }
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click());
        let pixels_per_point = ui.ctx().pixels_per_point();
        let window = window_for(rect, pixels_per_point, self.text_scale);
        if window.width == 0 || window.height == 0 {
            return;
        }
        self.handle_input(ui, &response, window);
        if self.chapters.is_some() {
            self.request(window);
        }
        self.paint(ui, rect, window);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Document, true, "Book page"));
    }

    /// Take the worker's replies, keeping the latest picture.
    fn receive(&mut self, ctx: &egui::Context) {
        loop {
            match self.replies.try_recv() {
                Ok(Reply::Opened { chapters }) => self.chapters = Some(chapters),
                Ok(Reply::Drawn(drawn)) => {
                    let Drawn {
                        chapter,
                        scroll,
                        height,
                        window,
                        picture,
                    } = drawn;
                    let size = [picture.width() as usize, picture.height() as usize];
                    let image = ColorImage::from_rgb(size, picture.as_raw());
                    let shown = Shown {
                        chapter,
                        scroll,
                        height,
                        window,
                    };
                    // The worker settles "the end" into an offset; keep it so later moves are
                    // relative to where the reader really is.
                    if chapter == self.chapter && self.scroll == Scroll::End {
                        self.scroll = Scroll::Offset(scroll);
                        self.requested = None;
                    }
                    if let Some(page) = &mut self.page {
                        page.texture.set(image, TextureOptions::LINEAR);
                        page.shown = shown;
                    } else {
                        let texture =
                            ctx.load_texture("reader-page", image, TextureOptions::LINEAR);
                        self.page = Some(Page { texture, shown });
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
            let chapter_keys = (
                input.key_pressed(Key::ArrowRight),
                input.key_pressed(Key::ArrowLeft),
                input.key_pressed(Key::Home),
                input.key_pressed(Key::End),
            );
            (input.smooth_scroll_delta.y, (keys, chapter_keys))
        });
        let (steps, (next, previous, home, end)) = keys;
        // Wheel deltas are in points, downwards negative.
        let wheel = if response.hovered() {
            -wheel * pixels_per_point
        } else {
            0.0
        };
        if next {
            self.next_chapter();
        } else if previous {
            self.previous_chapter(Scroll::Offset(0));
        } else if home {
            self.scroll = Scroll::Offset(0);
        } else if end {
            self.scroll = Scroll::End;
        } else if steps != 0.0 || wheel != 0.0 {
            self.scroll_by(steps + wheel, page_step, window);
        }
    }

    /// Scroll by `delta` device pixels, turning to the next or previous chapter when a page turn
    /// (a step of at least `page_step`) goes past either end.
    fn scroll_by(&mut self, delta: f32, page_step: f32, window: Window) {
        let Some(shown) = self.shown().filter(|shown| shown.chapter == self.chapter) else {
            return;
        };
        let bottom = shown.height.saturating_sub(window.height);
        let current = match self.scroll {
            Scroll::Offset(offset) => offset.min(bottom),
            Scroll::End => bottom,
        };
        let turns_page = delta.abs() >= page_step;
        if turns_page && delta > 0.0 && current >= bottom {
            self.next_chapter();
            return;
        }
        if turns_page && delta < 0.0 && current == 0 {
            self.previous_chapter(Scroll::End);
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

    /// Turn to the next chapter, if there is one.
    fn next_chapter(&mut self) {
        if self
            .chapters
            .is_some_and(|chapters| self.chapter + 1 < chapters)
        {
            self.go_to_chapter(self.chapter + 1, Scroll::Offset(0));
        }
    }

    /// Turn back to the previous chapter at `scroll`, if there is one.
    fn previous_chapter(&mut self, scroll: Scroll) {
        if self.chapter > 0 {
            self.go_to_chapter(self.chapter - 1, scroll);
        }
    }

    /// Show `chapter` at `scroll`.
    fn go_to_chapter(&mut self, chapter: usize, scroll: Scroll) {
        self.chapter = chapter;
        self.scroll = scroll;
    }

    /// Change the text size, keeping it within [`TEXT_SCALES`].
    fn set_text_scale(&mut self, scale: f32) {
        self.text_scale = scale.clamp(TEXT_SCALES.0, TEXT_SCALES.1);
    }

    /// Ask the worker for the current view, if it differs from the last one asked for.
    fn request(&mut self, window: Window) {
        let view = View {
            chapter: self.chapter,
            scroll: self.scroll.clone(),
            window,
        };
        if self.requested.as_ref() != Some(&view) {
            // The worker only stops when the window drops its end, so sending cannot fail
            // while the reader exists unless the worker panicked; then nothing more is drawn.
            let _ = self.views.send(view.clone());
            self.requested = Some(view);
        }
    }

    /// Draw the latest picture into `rect`, shifted to the wanted scroll position.
    fn paint(&self, ui: &Ui, rect: Rect, window: Window) {
        let Some(Page { texture, shown }) = &self.page else {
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
        let wanted = match self.scroll {
            Scroll::Offset(offset) if shown.chapter == self.chapter => {
                offset.min(shown.height.saturating_sub(window.height))
            }
            // A new chapter is being laid out: the old picture stays until it arrives.
            _ => shown.scroll,
        };
        // Pixel offsets are far below f32's exact range.
        #[expect(clippy::cast_precision_loss, reason = "see above")]
        let shift = (shown.scroll as f32 - wanted as f32) / pixels_per_point;
        #[expect(clippy::cast_precision_loss, reason = "see above")]
        let size = vec2(
            shown.window.width as f32 / pixels_per_point,
            shown.window.height as f32 / pixels_per_point,
        );
        let top_left = pos2(rect.left(), rect.top() + shift);
        ui.painter().with_clip_rect(rect).image(
            texture.id(),
            Rect::from_min_size(top_left, size),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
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
