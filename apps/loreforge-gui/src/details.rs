//! The book details panel: the selected book's cover, fields and description, as Calibre's
//! Book details panel shows them.

use eframe::egui::{self, Image, RichText, ScrollArea, Ui, vec2};
use jiff::tz::TimeZone;
use loreforge_core::library::model::Book;

use crate::covers::{Cover, CoverCache};
use crate::display;
use crate::library::LoadedLibrary;

/// Widest the cover is drawn, in points.
const COVER_WIDTH: f32 = 160.0;

/// What the reader asked for with the panel's buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// Open the metadata editor.
    Edit,
    /// Open the book in the reader.
    Read,
}

/// Draw `book`'s details into `ui`.
///
/// # Arguments
///
/// * `ui` - The region to fill, normally a side panel.
/// * `loaded` - The library the book is in.
/// * `book` - The book to show.
/// * `covers` - The library's cover thumbnails; [`CoverCache::begin_frame`] must have been
///   called this frame.
/// * `time_zone` - The zone dates are shown in.
///
/// # Returns
///
/// What a button asked for, if one was clicked. "Read" is offered only for books in a format
/// the reader shows (see [`crate::reader::readable_format`]).
pub fn show(
    ui: &mut Ui,
    loaded: &LoadedLibrary,
    book: &Book,
    covers: &mut CoverCache,
    time_zone: &TimeZone,
) -> Option<Request> {
    let request = ui
        .horizontal(|ui| {
            let readable = crate::reader::readable_format(book).is_some();
            let read = ui
                .add_enabled(readable, egui::Button::new("Read"))
                .clicked();
            let edit = ui.button("Edit metadata").clicked();
            // `then_some` turns a bool into an Option: Some(value) if true, None if false.
            read.then_some(Request::Read)
                .or(edit.then_some(Request::Edit))
        })
        .inner;
    ui.separator();
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        if let Some(Cover::Ready(texture)) =
            covers.cover(book.id, || loaded.library.cover_path(book), ui.ctx())
        {
            let size = texture.resolution_vec2();
            let width = COVER_WIDTH.min(ui.available_width());
            ui.add(Image::new((
                texture.id(),
                vec2(width, width * size.y / size.x),
            )));
        }
        ui.label(RichText::new(&book.title).heading());
        egui::Grid::new("book-details")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                let progress = loaded.progress.get(&book.id).copied();
                for (name, value) in rows(book, progress, time_zone) {
                    if !value.is_empty() {
                        ui.label(RichText::new(name).weak());
                        ui.add(egui::Label::new(value).wrap());
                        ui.end_row();
                    }
                }
            });
        if let Some(comments) = &book.comments {
            ui.separator();
            ui.add(egui::Label::new(display::comments_text(comments)).wrap());
        }
    });
    request
}

/// The fields shown, each with its name; empty values are skipped when drawn.
///
/// `progress` is how far through the book reading in LoreForge has got, from 0 to 1, if it
/// has been read here.
fn rows(book: &Book, progress: Option<f32>, time_zone: &TimeZone) -> [(&'static str, String); 11] {
    [
        ("Authors", display::authors(book)),
        (
            "Series",
            book.series.as_ref().map_or_else(String::new, |series| {
                format!(
                    "Book {} of {}",
                    display::series_index(series.index),
                    series.name
                )
            }),
        ),
        ("Tags", book.tags.join(", ")),
        (
            "Rating",
            book.rating.map_or_else(String::new, |rating| {
                format!("{} stars", display::stars(rating.half_stars()))
            }),
        ),
        (
            "Formats",
            book.files
                .iter()
                .map(|file| file.format.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        ),
        ("Publisher", book.publisher.clone().unwrap_or_default()),
        (
            "Published",
            display::date(book.published, time_zone, display::PUBLISHED_FORMAT),
        ),
        (
            "Added",
            display::date(book.added, time_zone, display::ADDED_FORMAT),
        ),
        ("Languages", book.languages.join(", ")),
        (
            "Identifiers",
            book.identifiers
                .iter()
                .map(|(scheme, value)| format!("{scheme}:{value}"))
                .collect::<Vec<_>>()
                .join(", "),
        ),
        (
            "Progress",
            progress.map_or_else(String::new, |fraction| {
                format!("{:.0}% read", fraction * 100.0)
            }),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use loreforge_core::library::ids::SeriesId;
    use loreforge_core::library::model::SeriesEntry;

    use super::*;
    use crate::library::tests::loaded_with;

    #[test]
    fn the_books_fields_and_description_are_shown() {
        let (folder, mut loaded) = loaded_with(&["Dune"]);
        let book = &mut loaded.books[0];
        book.series = Some(SeriesEntry {
            id: SeriesId::new(1),
            name: "Dune".to_owned(),
            index: 1.0,
        });
        book.comments = Some("<p>Spice &amp; sand.</p>".to_owned());
        let id = book.id;
        loaded.progress.insert(id, 0.426);
        let mut harness = Harness::new_ui_state(
            |ui,
             (loaded, covers, edit, _): &mut (
                LoadedLibrary,
                CoverCache,
                Option<Request>,
                tempfile::TempDir,
            )| {
                covers.begin_frame(ui.ctx());
                let book = loaded.books[0].clone();
                if let Some(request) = show(ui, loaded, &book, covers, &TimeZone::UTC) {
                    *edit = Some(request);
                }
            },
            (loaded, CoverCache::default(), None, folder),
        );
        harness.run();

        harness.get_by_label("Dune");
        harness.get_by_label("Test Author");
        harness.get_by_label("Book 1 of Dune");
        harness.get_by_label("TXT");
        harness.get_by_label("Spice & sand.");
        harness.get_by_label("43% read");
        harness.get_by_label("Edit metadata").click();
        harness.run();
        assert_eq!(harness.state().2, Some(Request::Edit));
        assert!(
            harness.get_by_label("Read").accesskit_node().is_disabled(),
            "a book with only a text file cannot be read"
        );
    }
}
