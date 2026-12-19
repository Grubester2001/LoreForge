//! The tag browser: the library's categories (authors, series, tags...) as expandable lists
//! with book counts. A click on an entry searches for its books; a second click clears it.
//!
//! The open categories are flattened into one list of rows of equal height, so only the rows
//! on screen are drawn even when a category holds tens of thousands of authors.

use eframe::egui::{self, RichText, ScrollArea, Sense, Ui, vec2};
use loreforge_core::library::categories::{Category, CategoryKind};

/// One line of the tag browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    /// A category's heading, by its position.
    Heading(usize),
    /// An entry, by the positions of its category and of itself in it.
    Entry(usize, usize),
}

/// Which categories are open and which entry is searched for.
#[derive(Debug, Default)]
pub struct TagBrowser {
    /// Whether each category is open, by position.
    open: Vec<bool>,
    /// The lines shown: every heading, and the entries of open categories.
    rows: Vec<Row>,
    /// The entry last clicked, whose search is in force.
    active: Option<(usize, usize)>,
}

impl TagBrowser {
    /// A browser of `categories` with every category closed, as Calibre starts.
    ///
    /// # Arguments
    ///
    /// * `categories` - The open library's categories; later calls must pass the same slice.
    #[must_use]
    pub fn new(categories: &[Category]) -> Self {
        let mut browser = Self {
            open: vec![false; categories.len()],
            rows: Vec::new(),
            active: None,
        };
        browser.layout(categories);
        browser
    }

    /// Show `categories` after the books changed, keeping which categories are open.
    ///
    /// # Arguments
    ///
    /// * `categories` - The library's new categories, one per category as before.
    pub fn refresh(&mut self, categories: &[Category]) {
        self.open.resize(categories.len(), false);
        self.active = None;
        self.layout(categories);
    }

    /// Forget the entry searched for, after the search was changed elsewhere.
    pub fn clear_active(&mut self) {
        self.active = None;
    }

    /// Draw the browser into `ui`.
    ///
    /// # Arguments
    ///
    /// * `ui` - The region to fill, normally a side panel.
    /// * `categories` - The slice the browser was made from.
    ///
    /// # Returns
    ///
    /// The search to apply if an entry was clicked: its search, or an empty one to list every
    /// book when the entry already in force was clicked again.
    pub fn show(&mut self, ui: &mut Ui, categories: &[Category]) -> Option<String> {
        let row_height = ui.text_style_height(&egui::TextStyle::Body);
        let mut toggled = None;
        let mut clicked = None;
        ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            row_height,
            self.rows.len(),
            |ui, visible| {
                for &row in &self.rows[visible] {
                    match row {
                        Row::Heading(category) => {
                            if heading(ui, &categories[category], self.open[category]) {
                                toggled = Some(category);
                            }
                        }
                        Row::Entry(category, position) => {
                            let entry = &categories[category].entries[position];
                            let active = self.active == Some((category, position));
                            let text = format!(
                                "{} ({})",
                                entry_name(categories[category].kind, &entry.name),
                                entry.count
                            );
                            ui.horizontal(|ui| {
                                ui.add_space(row_height);
                                if ui.selectable_label(active, text).clicked() {
                                    clicked = Some((category, position));
                                }
                            });
                        }
                    }
                }
            },
        );
        if let Some(category) = toggled {
            self.open[category] = !self.open[category];
            self.layout(categories);
        }
        let clicked = clicked?;
        if self.active == Some(clicked) {
            self.active = None;
            return Some(String::new());
        }
        self.active = Some(clicked);
        let (category, position) = clicked;
        Some(categories[category].entries[position].search.clone())
    }

    /// Rebuild the rows from the open categories.
    fn layout(&mut self, categories: &[Category]) {
        self.rows.clear();
        for (position, category) in categories.iter().enumerate() {
            self.rows.push(Row::Heading(position));
            if self.open[position] {
                self.rows
                    .extend((0..category.entries.len()).map(|entry| Row::Entry(position, entry)));
            }
        }
    }
}

/// Draw a category's heading with its number of entries, open or closed.
///
/// # Returns
///
/// Whether it was clicked.
fn heading(ui: &mut Ui, category: &Category, open: bool) -> bool {
    ui.horizontal(|ui| {
        let size = ui.text_style_height(&egui::TextStyle::Body);
        let (_, icon) = ui.allocate_exact_size(vec2(size, size), Sense::click());
        // The same turning triangle a collapsing header draws.
        egui::collapsing_header::paint_default_icon(ui, if open { 1.0 } else { 0.0 }, &icon);
        let text = format!("{} ({})", category.kind.heading(), category.entries.len());
        let label = ui.selectable_label(false, RichText::new(text).strong());
        icon.clicked() || label.clicked()
    })
    .inner
}

/// How an entry's name reads: ratings as a number of stars.
fn entry_name(kind: CategoryKind, name: &str) -> std::borrow::Cow<'_, str> {
    match kind {
        CategoryKind::Ratings if name == "1" => "1 star".into(),
        CategoryKind::Ratings => format!("{name} stars").into(),
        CategoryKind::Authors
        | CategoryKind::Languages
        | CategoryKind::Series
        | CategoryKind::Formats
        | CategoryKind::Publishers
        | CategoryKind::Tags
        | CategoryKind::Identifiers => name.into(),
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use loreforge_core::library::categories::categories;

    use super::*;
    use crate::library::tests::loaded_with;

    /// The browser, its categories, and the search last asked for.
    type State = (TagBrowser, Vec<Category>, Option<String>);

    fn harness(titles: &[&str]) -> Harness<'static, State> {
        let (_folder, loaded) = loaded_with(titles);
        let found = categories(&loaded.books);
        let mut harness = Harness::new_ui_state(
            |ui, (browser, found, searched): &mut State| {
                if let Some(search) = browser.show(ui, found) {
                    *searched = Some(search);
                }
            },
            (TagBrowser::new(&found), found, None),
        );
        harness.run();
        harness
    }

    #[test]
    fn categories_start_closed_and_open_on_a_click() {
        let mut harness = harness(&["Dune", "Emma"]);
        assert!(harness.query_by_label("Test Author (2)").is_none());

        harness.get_by_label("Authors (1)").click();
        harness.run();

        harness.get_by_label("Authors (1)");
        harness.get_by_label("Test Author (2)");
    }

    #[test]
    fn clicking_an_entry_searches_and_clicking_again_clears() {
        let mut harness = harness(&["Dune"]);
        harness.get_by_label("Formats (1)").click();
        harness.run();

        harness.get_by_label("TXT (1)").click();
        harness.run();
        assert_eq!(harness.state().2.as_deref(), Some(r#"formats:"=TXT""#));

        harness.get_by_label("TXT (1)").click();
        harness.run();
        assert_eq!(harness.state().2.as_deref(), Some(""));
    }

    #[test]
    fn ratings_read_as_stars() {
        assert_eq!(entry_name(CategoryKind::Ratings, "1"), "1 star");
        assert_eq!(entry_name(CategoryKind::Ratings, "4"), "4 stars");
        assert_eq!(entry_name(CategoryKind::Tags, "4"), "4");
    }
}
