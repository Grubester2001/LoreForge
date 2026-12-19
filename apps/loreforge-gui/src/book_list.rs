//! The library's book list: a table of Calibre's standard columns that sorts by a click on a
//! heading, or a grid of covers, narrowed by a search. Both lay out only what is on screen, so
//! 100,000 books scroll as smoothly as ten.

use eframe::egui::{
    self, Align, Color32, Label, Layout, RichText, Sense, Shape, Stroke, TextEdit, Ui, pos2, vec2,
};
use egui_extras::{Column as TableColumn, TableBuilder};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use loreforge_core::library::ids::BookId;
use loreforge_core::library::listing::{Column, Direction, Listing, largest_file};
use loreforge_core::library::model::Book;
use loreforge_core::library::search::{Query, SearchContext};

use crate::cover_grid;
use crate::covers::CoverCache;
use crate::library::LoadedLibrary;

/// Bytes in one of the megabytes the size column shows (Calibre's MB are mebibytes).
const BYTES_PER_MEGABYTE: f64 = 1024.0 * 1024.0;

/// How the books are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    /// A table with a row per book.
    #[default]
    Table,
    /// A grid of covers.
    Grid,
}

/// What the book list shows of an open library: which books, in what order, and which one is
/// selected.
#[derive(Debug)]
pub struct BookList {
    /// The listed books as positions into the library's books.
    listing: Listing,
    /// The text in the search field.
    search: String,
    /// Why the search text is not a valid search, if it is not.
    search_error: Option<String>,
    /// The book last clicked.
    selected: Option<BookId>,
    /// The zone dates are shown in.
    time_zone: TimeZone,
    /// Table or grid.
    view: View,
    /// Cover thumbnails for the grid.
    covers: CoverCache,
}

/// An empty list, for while no library is open. (`TimeZone` has no default of its own, so this
/// is written out rather than derived.)
impl Default for BookList {
    fn default() -> Self {
        Self::new(&[])
    }
}

impl BookList {
    /// A list of every one of `books`, in the library's order, with no search and no selection.
    ///
    /// # Arguments
    ///
    /// * `books` - The open library's books; later calls must pass the same slice.
    #[must_use]
    pub fn new(books: &[Book]) -> Self {
        Self {
            listing: Listing::new(books),
            search: String::new(),
            search_error: None,
            selected: None,
            time_zone: TimeZone::system(),
            view: View::default(),
            covers: CoverCache::default(),
        }
    }

    /// How many books are listed (those matching the search).
    #[must_use]
    pub fn shown(&self) -> usize {
        self.listing.rows().len()
    }

    /// The text in the search field.
    #[cfg(test)]
    pub fn search(&self) -> &str {
        &self.search
    }

    /// Search for `text`, as if it had been typed into the search field.
    ///
    /// # Arguments
    ///
    /// * `text` - The search; empty lists every book.
    /// * `books` - The slice the list was made from.
    pub fn set_search(&mut self, text: String, books: &[Book]) {
        self.search = text;
        self.apply_search(books);
    }

    /// Draw the tool bar and the table or grid into `ui`.
    ///
    /// # Arguments
    ///
    /// * `ui` - The region to fill.
    /// * `loaded` - The library the list was made from.
    ///
    /// # Returns
    ///
    /// Whether the search was edited in the search field this frame.
    pub fn show(&mut self, ui: &mut Ui, loaded: &LoadedLibrary) -> bool {
        let books = &loaded.books;
        let edited = self.tool_bar(ui, books);
        ui.add_space(4.0);
        match self.view {
            View::Table => self.table(ui, books),
            View::Grid => {
                self.covers.begin_frame(ui.ctx());
                let rows = self.listing.rows();
                if let Some(book) =
                    cover_grid::show(ui, loaded, rows, &mut self.covers, self.selected)
                {
                    self.selected = Some(book);
                }
            }
        }
        edited
    }

    /// The view switch, the sort choice for the grid (the table sorts by its headings), the
    /// search field, and the reason the search is invalid if it is.
    ///
    /// Returns whether the search was edited.
    fn tool_bar(&mut self, ui: &mut Ui, books: &[Book]) -> bool {
        let mut edited = false;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.view, View::Table, "Table");
            ui.selectable_value(&mut self.view, View::Grid, "Grid");
            if self.view == View::Grid {
                self.sort_choice(ui, books);
            }
            ui.separator();
            ui.label("Search");
            let field = TextEdit::singleline(&mut self.search)
                .hint_text("e.g. title:dune or tag:fiction")
                .desired_width(f32::INFINITY);
            // The field fills the row; an error message, if any, gets a row of its own.
            if ui.add(field).changed() {
                self.apply_search(books);
                edited = true;
            }
        });
        if let Some(error) = &self.search_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        edited
    }

    /// A menu of the columns to sort by and a button that reverses the order.
    fn sort_choice(&mut self, ui: &mut Ui, books: &[Book]) {
        let sort = self.listing.sort();
        let mut chosen = None;
        ui.label("Sort");
        egui::ComboBox::from_id_salt("grid-sort")
            .selected_text(sort.map_or("None", |(column, _)| column.heading()))
            .show_ui(ui, |ui| {
                for column in Column::ALL {
                    let current = sort.is_some_and(|(sorted, _)| sorted == column);
                    if ui.selectable_label(current, column.heading()).clicked() {
                        chosen = Some(column);
                    }
                }
            })
            .response
            // Screen readers (and the tests) know the menu by this name.
            .widget_info(|| {
                egui::WidgetInfo::labeled(egui::accesskit::Role::ComboBox, true, "Sort by")
            });
        if let Some(column) = chosen {
            self.listing
                .sort_by(books, column, column.first_direction());
        }
        if let Some((column, direction)) = sort {
            let name = match direction {
                Direction::Ascending => "Ascending",
                Direction::Descending => "Descending",
            };
            if ui.button(name).on_hover_text("Reverse the order").clicked() {
                self.listing.sort_by(books, column, direction.reversed());
            }
        }
    }

    /// List the books matching the search text. An invalid search keeps the previous list.
    fn apply_search(&mut self, books: &[Book]) {
        let text = self.search.trim();
        if text.is_empty() {
            self.search_error = None;
            self.listing.filter(books, None, &SearchContext::now());
            return;
        }
        match Query::parse(text) {
            Ok(query) => {
                self.search_error = None;
                self.listing
                    .filter(books, Some(&query), &SearchContext::now());
            }
            Err(error) => self.search_error = Some(error.to_string()),
        }
    }

    /// The table: a heading per column and a row per listed book, of which only those on
    /// screen are laid out.
    fn table(&mut self, ui: &mut Ui, books: &[Book]) {
        let row_height = row_height(ui);
        let mut clicked_heading = None;
        let mut clicked_book = None;
        let sort = self.listing.sort();

        let mut builder = TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center));
        for column in Column::ALL {
            builder = builder.column(table_column(column));
        }
        builder
            .header(row_height * 1.5, |mut header| {
                for column in Column::ALL {
                    header.col(|ui| {
                        if heading(ui, column, sort) {
                            clicked_heading = Some(column);
                        }
                    });
                }
            })
            .body(|body| {
                let rows = self.listing.rows();
                // `rows` calls the closure only for the rows in view, with their indexes.
                body.rows(row_height, rows.len(), |mut row| {
                    let book = &books[rows[row.index()]];
                    row.set_selected(self.selected == Some(book.id));
                    for column in Column::ALL {
                        row.col(|ui| {
                            ui.add(
                                Label::new(cell_text(book, column, &self.time_zone))
                                    .selectable(false)
                                    .truncate(),
                            );
                        });
                    }
                    if row.response().clicked() {
                        clicked_book = Some(book.id);
                    }
                });
            });

        // The table borrowed the listing while drawing; changes wait until it is done.
        if let Some(column) = clicked_heading {
            self.listing.toggle_sort(books, column);
        }
        if clicked_book.is_some() {
            self.selected = clicked_book;
        }
    }
}

/// How wide `column` starts out; the last column takes what is left.
fn table_column(column: Column) -> TableColumn {
    let width = match column {
        Column::Title => 260.0,
        Column::Authors => 160.0,
        Column::Series | Column::Tags => 140.0,
        Column::Publisher => 120.0,
        Column::Added | Column::Published => 90.0,
        Column::Size | Column::Rating => 70.0,
    };
    TableColumn::initial(width).at_least(30.0).clip(true)
}

/// Draw `column`'s heading, with a triangle pointing the sort direction if the table is sorted
/// by it.
///
/// # Returns
///
/// Whether the heading was clicked.
fn heading(ui: &mut Ui, column: Column, sort: Option<(Column, Direction)>) -> bool {
    let response = ui.add(
        Label::new(RichText::new(column.heading()).strong())
            .selectable(false)
            .sense(Sense::click()),
    );
    if let Some((_, direction)) = sort.filter(|(sorted, _)| *sorted == column) {
        sort_arrow(ui, direction);
    }
    response.clicked()
}

/// The height of a line of body text.
fn row_height(ui: &Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body)
}

/// Paint a small triangle after the last widget, pointing up for ascending and down for
/// descending.
fn sort_arrow(ui: &mut Ui, direction: Direction) {
    let size = row_height(ui) * 0.5;
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let (tip, base) = match direction {
        Direction::Ascending => (rect.top(), rect.bottom()),
        Direction::Descending => (rect.bottom(), rect.top()),
    };
    let points = vec![
        pos2(rect.center().x, tip),
        pos2(rect.right(), base),
        pos2(rect.left(), base),
    ];
    let color: Color32 = ui.visuals().strong_text_color();
    ui.painter()
        .add(Shape::convex_polygon(points, color, Stroke::NONE));
}

/// What `book` shows in `column`.
fn cell_text(book: &Book, column: Column, time_zone: &TimeZone) -> String {
    match column {
        Column::Title => book.title.clone(),
        Column::Authors => book
            .authors
            .iter()
            .map(|author| author.name.as_str())
            .collect::<Vec<_>>()
            .join(" & "),
        Column::Added => date(book.added, time_zone, "%d %b %Y"),
        Column::Size => megabytes(largest_file(book)),
        Column::Rating => book
            .rating
            .map_or_else(String::new, |rating| stars(rating.half_stars())),
        Column::Tags => book.tags.join(", "),
        Column::Series => book.series.as_ref().map_or_else(String::new, |series| {
            format!("{} [{}]", series.name, series_index(series.index))
        }),
        Column::Publisher => book.publisher.clone().unwrap_or_default(),
        Column::Published => date(book.published, time_zone, "%b %Y"),
    }
}

/// `moment` as a calendar date in `time_zone`, written with the strftime `pattern`; empty if
/// there is none.
fn date(moment: Option<Timestamp>, time_zone: &TimeZone, pattern: &str) -> String {
    moment.map_or_else(String::new, |moment| {
        time_zone.to_datetime(moment).strftime(pattern).to_string()
    })
}

/// A size in bytes as megabytes with one decimal, as Calibre's size column shows it.
fn megabytes(bytes: u64) -> String {
    // `as f64` may round sizes beyond 2^53 bytes (8 PiB), far past any book.
    #[allow(clippy::cast_precision_loss)]
    let megabytes = bytes as f64 / BYTES_PER_MEGABYTE;
    format!("{megabytes:.1}")
}

/// A rating in half stars as a number of stars: "4" or "4.5".
fn stars(half_stars: u8) -> String {
    let whole = half_stars / 2;
    if half_stars.is_multiple_of(2) {
        whole.to_string()
    } else {
        format!("{whole}.5")
    }
}

/// A series position as Calibre writes it: whole numbers without a decimal point.
fn series_index(index: f64) -> String {
    if index.fract() == 0.0 {
        format!("{index:.0}")
    } else {
        index.to_string()
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use loreforge_core::library::model::Rating;

    use super::*;
    use crate::library::tests::loaded_with;

    /// A book list and the library it shows.
    struct Fixture {
        list: BookList,
        loaded: LoadedLibrary,
        /// Holds the library's files until the test ends.
        _folder: tempfile::TempDir,
    }

    /// A harness drawing a book list of a new library with `titles`.
    fn harness(titles: &[&str]) -> Harness<'static, Fixture> {
        let (folder, loaded) = loaded_with(titles);
        harness_of(folder, loaded)
    }

    /// A harness drawing a book list of `loaded`, stored in `folder`.
    fn harness_of(folder: tempfile::TempDir, loaded: LoadedLibrary) -> Harness<'static, Fixture> {
        let fixture = Fixture {
            list: BookList::new(&loaded.books),
            loaded,
            _folder: folder,
        };
        let mut harness = Harness::new_ui_state(
            |ui, fixture: &mut Fixture| {
                fixture.list.show(ui, &fixture.loaded);
            },
            fixture,
        );
        harness.run();
        harness
    }

    /// A harness of `count` copies of one real book, titled "Book 0", "Book 1", ...
    fn harness_of_many(count: usize) -> Harness<'static, Fixture> {
        let (folder, mut loaded) = loaded_with(&["template"]);
        let template = loaded.books.remove(0);
        loaded.books = (0..count)
            .map(|number| {
                let mut book = template.clone();
                book.id = BookId::new(i64::try_from(number).expect("small count") + 1);
                book.title = format!("Book {number}");
                book.title_sort.clone_from(&book.title);
                book
            })
            .collect();
        harness_of(folder, loaded)
    }

    /// Click into the search field and type `text`.
    fn search(harness: &mut Harness<'_, Fixture>, text: &str) {
        harness
            .get_by_role(egui::accesskit::Role::TextInput)
            .click();
        harness.run();
        harness
            .get_by_role(egui::accesskit::Role::TextInput)
            .type_text(text);
        harness.run();
    }

    fn listed_titles(harness: &Harness<'_, Fixture>) -> Vec<String> {
        let Fixture { list, loaded, .. } = harness.state();
        list.listing
            .rows()
            .iter()
            .map(|&row| loaded.books[row].title.clone())
            .collect()
    }

    #[test]
    fn every_book_is_listed_under_the_standard_headings() {
        let harness = harness(&["Dune", "Emma"]);

        for column in Column::ALL {
            harness.get_by_label(column.heading());
        }
        harness.get_by_label("Dune");
        harness.get_by_label("Emma");
        assert_eq!(harness.state().list.shown(), 2);
    }

    #[test]
    fn clicking_a_heading_sorts_and_clicking_again_reverses() {
        let mut harness = harness(&["Emma", "Dune", "Walden"]);

        harness.get_by_label("Title").click();
        harness.run();
        assert_eq!(listed_titles(&harness), ["Dune", "Emma", "Walden"]);

        harness.get_by_label("Title").click();
        harness.run();
        assert_eq!(listed_titles(&harness), ["Walden", "Emma", "Dune"]);
        assert_eq!(
            harness.state().list.listing.sort(),
            Some((Column::Title, Direction::Descending))
        );
    }

    #[test]
    fn clicking_a_row_selects_its_book() {
        let mut harness = harness(&["Dune", "Emma"]);
        let emma = harness
            .state()
            .loaded
            .books
            .iter()
            .find(|book| book.title == "Emma")
            .map(|b| b.id);

        harness.get_by_label("Emma").click();
        harness.run();

        assert_eq!(harness.state().list.selected, emma);
    }

    #[test]
    fn typing_a_search_narrows_the_list() {
        let mut harness = harness(&["Dune", "Emma", "Children of Dune"]);

        search(&mut harness, "title:dune");

        let mut titles = listed_titles(&harness);
        titles.sort();
        assert_eq!(titles, ["Children of Dune", "Dune"]);
        assert!(harness.query_by_label("Emma").is_none());
    }

    #[test]
    fn an_invalid_search_is_explained_and_keeps_the_list() {
        let mut harness = harness(&["Dune", "Emma"]);

        search(&mut harness, "title:dune or");

        let error = harness
            .state()
            .list
            .search_error
            .clone()
            .expect("the search is invalid");
        harness.get_by_label(&error);
        assert_eq!(harness.state().list.shown(), 2);

        // Clearing the field lists everything again.
        let Fixture { list, loaded, .. } = harness.state_mut();
        list.search.clear();
        list.apply_search(&loaded.books);
        harness.run();
        assert!(harness.state().list.search_error.is_none());
        assert_eq!(harness.state().list.shown(), 2);
    }

    #[test]
    fn only_the_rows_on_screen_are_laid_out() {
        let mut harness = harness_of_many(100_000);

        harness.get_by_label("Book 0");
        assert!(harness.query_by_label("Book 50000").is_none());

        // Sorting by title descending brings the last title to the top.
        harness.get_by_label("Title").click();
        harness.run();
        harness.get_by_label("Title").click();
        harness.run();
        harness.get_by_label("Book 99999");
        assert_eq!(harness.state().list.shown(), 100_000);
    }

    #[test]
    fn the_grid_shows_every_book_and_a_click_selects_one() {
        let mut harness = harness(&["Dune", "Emma"]);

        harness.get_by_label("Grid").click();
        harness.run();
        assert_eq!(harness.state().list.view, View::Grid);
        harness.get_by_label("Emma").click();
        harness.run();

        let emma = harness
            .state()
            .loaded
            .books
            .iter()
            .find(|book| book.title == "Emma");
        assert_eq!(harness.state().list.selected, emma.map(|book| book.id));
        harness.get_by_label("Dune");
    }

    #[test]
    fn the_grid_sorts_from_its_menu() {
        let mut harness = harness(&["Emma", "Dune", "Walden"]);
        harness.get_by_label("Grid").click();
        harness.run();

        harness.get_by_label("Sort by").click();
        harness.run();
        harness.get_by_label("Title").click();
        harness.run();

        assert_eq!(listed_titles(&harness), ["Dune", "Emma", "Walden"]);
        assert_eq!(
            harness.state().list.listing.sort(),
            Some((Column::Title, Direction::Ascending))
        );
    }

    #[test]
    fn the_grid_order_can_be_reversed() {
        let mut harness = harness(&["Emma", "Dune"]);
        harness.get_by_label("Grid").click();
        harness.run();
        harness.get_by_label("Sort by").click();
        harness.run();
        harness.get_by_label("Title").click();
        harness.run();

        harness.get_by_label("Ascending").click();
        harness.run();

        assert_eq!(listed_titles(&harness), ["Emma", "Dune"]);
        harness.get_by_label("Descending");
    }

    #[test]
    fn the_grid_draws_a_books_cover() {
        let (folder, mut loaded) = loaded_with(&["Dune"]);
        let book = loaded.books[0].id;
        loaded
            .library
            .set_cover(book, &crate::covers::tests::jpeg(300, 450))
            .expect("set the cover");
        loaded.books = loaded.library.books().expect("reload the books");
        let mut harness = harness_of(folder, loaded);

        harness.get_by_label("Grid").click();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !harness.state().list.covers.is_ready(book) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
            harness.run();
        }

        assert!(harness.state().list.covers.is_ready(book));
    }

    #[test]
    fn the_grid_draws_only_the_rows_on_screen() {
        let mut harness = harness_of_many(100_000);

        harness.get_by_label("Grid").click();
        harness.run();

        harness.get_by_label("Book 0");
        assert!(harness.query_by_label("Book 50000").is_none());
    }

    #[test]
    fn cells_read_like_calibre() {
        let (_folder, mut loaded) = loaded_with(&["Dune"]);
        let mut book = loaded.books.remove(0);
        book.rating = Rating::from_half_stars(9);
        book.tags = vec!["Fiction".to_owned(), "Classic".to_owned()];
        let zone = TimeZone::UTC;

        assert_eq!(cell_text(&book, Column::Authors, &zone), "Test Author");
        assert_eq!(cell_text(&book, Column::Rating, &zone), "4.5");
        assert_eq!(cell_text(&book, Column::Tags, &zone), "Fiction, Classic");
        assert_eq!(megabytes(3 * 1024 * 1024 / 2), "1.5");
        assert_eq!(stars(8), "4");
        assert_eq!(series_index(2.0), "2");
        assert_eq!(series_index(2.5), "2.5");
        let moment: Timestamp = "2024-03-05T12:00:00Z".parse().expect("valid time");
        assert_eq!(date(Some(moment), &zone, "%d %b %Y"), "05 Mar 2024");
        assert_eq!(date(Some(moment), &zone, "%b %Y"), "Mar 2024");
        assert_eq!(date(None, &zone, "%b %Y"), "");
    }
}
