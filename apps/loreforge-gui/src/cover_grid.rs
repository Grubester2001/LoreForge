//! The cover grid: the listed books as covers with their titles beneath, as many to a row as
//! fit. Only the rows on screen are drawn, and only their covers are decoded.

use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    self, Align2, Image, Rect, ScrollArea, Sense, StrokeKind, TextStyle, Ui, Vec2, WidgetInfo,
    pos2, vec2,
};
use loreforge_core::library::model::Book;

use crate::covers::{Cover, CoverCache};
use crate::library::LoadedLibrary;

/// Width of a cover in the grid, in points (scaled by the zoom like everything else).
const COVER_WIDTH: f32 = 120.0;
/// Height of a cover in the grid, in points: the 2:3 shape most covers have.
const COVER_HEIGHT: f32 = 180.0;
/// Most lines of the title written on a book without a cover.
const PLACEHOLDER_LINES: usize = 6;

/// Which book is selected and where to scroll.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Focus {
    /// The selected book's position in the library's books.
    pub selected: Option<usize>,
    /// The index in the listed rows to bring into view this frame.
    pub scroll_to: Option<usize>,
}

/// Draw the listed books as a grid of covers.
///
/// # Arguments
///
/// * `ui` - The region to fill.
/// * `loaded` - The open library.
/// * `rows` - Positions in `loaded.books` of the books to show, in order.
/// * `covers` - The library's cover thumbnails; [`CoverCache::begin_frame`] must have been
///   called this frame.
/// * `focus` - The selected book, drawn outlined, and the row to scroll to, if any.
///
/// # Returns
///
/// The position in `loaded.books` of the book clicked this frame, if any.
pub fn show(
    ui: &mut Ui,
    loaded: &LoadedLibrary,
    rows: &[usize],
    covers: &mut CoverCache,
    focus: Focus,
) -> Option<usize> {
    let spacing = ui.spacing().item_spacing;
    let title_height = ui.text_style_height(&TextStyle::Body);
    let cell = vec2(COVER_WIDTH, COVER_HEIGHT + spacing.y + title_height);
    // Whole cells per row, at least one; `as usize` drops the fraction (and is never negative
    // here, as `max(1.0)` ensures).
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let per_row = ((ui.available_width() + spacing.x) / (cell.x + spacing.x))
        .floor()
        .max(1.0) as usize;
    let mut clicked = None;
    let mut scroll = ScrollArea::vertical().auto_shrink(false);
    if let Some(index) = focus.scroll_to {
        // Line `index / per_row` at the top; each line is a cell plus the spacing below it.
        #[allow(clippy::cast_precision_loss)]
        let line = (index / per_row) as f32;
        scroll = scroll.vertical_scroll_offset(line * (cell.y + spacing.y));
    }
    scroll.show_rows(ui, cell.y, rows.len().div_ceil(per_row), |ui, visible| {
        // `chunks` splits the rows into slices of `per_row`, like a grouper recipe in
        // Python; `skip` and `take` keep the rows in view.
        for line in rows.chunks(per_row).skip(visible.start).take(visible.len()) {
            ui.horizontal(|ui| {
                for &row in line {
                    let book = &loaded.books[row];
                    let cover = covers.cover(book.id, || loaded.library.cover_path(book), ui.ctx());
                    if book_cell(ui, book, cover, focus.selected == Some(row), cell) {
                        clicked = Some(row);
                    }
                }
            });
        }
    });
    clicked
}

/// Draw one book: its cover (or its title on a blank one) and its title beneath.
///
/// # Returns
///
/// Whether it was clicked.
fn book_cell(ui: &mut Ui, book: &Book, cover: Option<&Cover>, selected: bool, size: Vec2) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    // Screen readers (and the tests) know the cell by the book's title.
    response.widget_info(|| {
        WidgetInfo::selected(egui::accesskit::Role::Button, true, selected, &book.title)
    });
    let cover_rect = Rect::from_min_size(rect.min, vec2(size.x, COVER_HEIGHT));
    let visuals = ui.visuals();
    let painter = ui.painter();
    if let Some(Cover::Ready(texture)) = cover {
        // Scale the thumbnail to fit the cover area, centred, keeping its shape.
        let fitted =
            texture.resolution_vec2() * (cover_rect.size() / texture.resolution_vec2()).min_elem();
        let image_rect = Rect::from_center_size(cover_rect.center(), fitted);
        Image::new((texture.id(), fitted)).paint_at(ui, image_rect);
    } else {
        painter.rect_filled(cover_rect, 4.0, visuals.faint_bg_color);
        painter.rect_stroke(
            cover_rect,
            4.0,
            visuals.widgets.noninteractive.bg_stroke,
            StrokeKind::Inside,
        );
        let mut job = text_job(ui, &book.title, cover_rect.width() - 12.0);
        job.wrap.max_rows = PLACEHOLDER_LINES;
        job.halign = egui::Align::Center;
        let galley = painter.layout_job(job);
        painter.galley(
            pos2(cover_rect.center().x, cover_rect.top() + 12.0),
            galley,
            visuals.text_color(),
        );
    }
    let mut title = text_job(ui, &book.title, size.x);
    title.wrap = TextWrapping::truncate_at_width(size.x);
    let galley = painter.layout_job(title);
    let title_top = rect.bottom() - galley.size().y;
    painter.galley(
        Align2::CENTER_TOP
            .align_size_within_rect(
                galley.size(),
                Rect::from_x_y_ranges(rect.x_range(), title_top..=rect.bottom()),
            )
            .min,
        galley,
        visuals.text_color(),
    );
    if selected || response.hovered() {
        let stroke = if selected {
            visuals.selection.stroke
        } else {
            visuals.widgets.hovered.bg_stroke
        };
        painter.rect_stroke(rect.expand(3.0), 4.0, stroke, StrokeKind::Outside);
    }
    response.clicked()
}

/// `text` in the body font, wrapped at `width`.
fn text_job(ui: &Ui, text: &str, width: f32) -> LayoutJob {
    LayoutJob::simple(
        text.to_owned(),
        TextStyle::Body.resolve(ui.style()),
        ui.visuals().text_color(),
        width,
    )
}
