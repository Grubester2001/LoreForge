//! The metadata editor: one book's standard fields as text boxes. Saving sends only the fields
//! that were changed, as one edit.

use eframe::egui::{self, Id, Modal, TextEdit, Ui};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use loreforge_core::library::calibre::{BookEdit, FieldChange};
use loreforge_core::library::ids::BookId;
use loreforge_core::library::model::{Book, Rating};

use crate::display;

/// How the editor writes dates, and reads them back.
const DATE_FORMAT: &str = "%Y-%m-%d";

/// The editor's fields as text, the way they are typed.
#[derive(Debug, Clone, PartialEq, Default)]
struct Fields {
    title: String,
    /// Authors separated by `&`.
    authors: String,
    /// Tags separated by commas.
    tags: String,
    series: String,
    series_index: String,
    publisher: String,
    /// The rating in half stars, 0 for none.
    rating: u8,
    /// Language codes or names separated by commas.
    languages: String,
    /// `type:value` pairs separated by commas.
    identifiers: String,
    /// The publication date as `YYYY-MM-DD`, or empty.
    published: String,
    /// The description as plain text, paragraphs separated by blank lines.
    comments: String,
}

impl Fields {
    /// The fields as `book` has them, with dates in `time_zone`.
    fn of(book: &Book, time_zone: &TimeZone) -> Self {
        Self {
            title: book.title.clone(),
            authors: display::authors(book),
            tags: book.tags.join(", "),
            series: book
                .series
                .as_ref()
                .map_or_else(String::new, |series| series.name.clone()),
            series_index: display::series_index(
                book.series.as_ref().map_or(1.0, |series| series.index),
            ),
            publisher: book.publisher.clone().unwrap_or_default(),
            rating: book.rating.map_or(0, Rating::half_stars),
            languages: book.languages.join(", "),
            identifiers: book
                .identifiers
                .iter()
                .map(|(scheme, value)| format!("{scheme}:{value}"))
                .collect::<Vec<_>>()
                .join(", "),
            published: display::date(book.published, time_zone, DATE_FORMAT),
            comments: book
                .comments
                .as_deref()
                .map_or_else(String::new, display::comments_text),
        }
    }
}

/// What the person decided in the editor.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Save these changes to the book. (Boxed: an edit is large, and `Cancel` then costs only
    /// a pointer's worth of space.)
    Save(Box<BookEdit>),
    /// Close without saving.
    Cancel,
}

/// The metadata editor for one book.
#[derive(Debug)]
pub struct EditDialog {
    /// The book edited.
    book: BookId,
    /// Its position in the library's books.
    position: usize,
    /// The fields as the book had them when the editor opened.
    original: Fields,
    /// The fields as edited.
    fields: Fields,
    /// Why the last save failed, if it did.
    error: Option<String>,
}

impl EditDialog {
    /// An editor of `book`, with its current values.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to edit.
    /// * `position` - Its position in the library's books.
    /// * `time_zone` - The zone dates are shown in.
    #[must_use]
    pub fn new(book: &Book, position: usize, time_zone: &TimeZone) -> Self {
        let original = Fields::of(book, time_zone);
        Self {
            book: book.id,
            position,
            fields: original.clone(),
            original,
            error: None,
        }
    }

    /// The book edited.
    #[must_use]
    pub const fn book(&self) -> BookId {
        self.book
    }

    /// The edited book's position in the library's books.
    #[must_use]
    pub const fn position(&self) -> usize {
        self.position
    }

    /// Show why saving failed; the editor stays open.
    pub fn set_error(&mut self, message: String) {
        self.error = Some(message);
    }

    /// Draw the editor over the window.
    ///
    /// # Arguments
    ///
    /// * `ctx` - The window's egui context.
    /// * `time_zone` - The zone dates are read in.
    ///
    /// # Returns
    ///
    /// What the person decided this frame, if anything.
    pub fn show(&mut self, ctx: &egui::Context, time_zone: &TimeZone) -> Option<Decision> {
        let mut decision = None;
        let modal = Modal::new(Id::unique("edit-metadata")).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.heading("Edit metadata");
            egui::Grid::new("edit-fields")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| self.field_rows(ui));
            ui.label("Comments");
            labelled_multiline(ui, "Comments", &mut self.fields.comments);
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    match self.edit(time_zone) {
                        Ok(edit) => decision = Some(Decision::Save(Box::new(edit))),
                        Err(message) => self.error = Some(message),
                    }
                }
                if ui.button("Cancel").clicked() {
                    decision = Some(Decision::Cancel);
                }
            });
        });
        // Escape or a click outside closes the editor without saving.
        if modal.should_close() && decision.is_none() {
            decision = Some(Decision::Cancel);
        }
        decision
    }

    /// The rows of labelled fields.
    fn field_rows(&mut self, ui: &mut Ui) {
        let fields = &mut self.fields;
        for (label, text) in [
            ("Title", &mut fields.title),
            ("Authors", &mut fields.authors),
            ("Tags", &mut fields.tags),
            ("Series", &mut fields.series),
            ("Number", &mut fields.series_index),
            ("Publisher", &mut fields.publisher),
            ("Languages", &mut fields.languages),
            ("Identifiers", &mut fields.identifiers),
            ("Published", &mut fields.published),
        ] {
            let name = ui.label(label);
            ui.add(TextEdit::singleline(text).desired_width(f32::INFINITY))
                .labelled_by(name.id);
            ui.end_row();
        }
        let name = ui.label("Rating");
        ui.add(
            egui::Slider::new(&mut fields.rating, 0..=Rating::MAX_HALF_STARS).custom_formatter(
                |half_stars, _| match half_stars {
                    0.0 => "none".to_owned(),
                    // The slider only holds whole half stars from 0 to 10.
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    half_stars => format!("{} stars", display::stars(half_stars as u8)),
                },
            ),
        )
        .labelled_by(name.id);
        ui.end_row();
    }

    /// The changes made, field by field.
    ///
    /// # Errors
    ///
    /// Returns a message for a field that cannot be read: a series number that is not a
    /// number, an identifier without a type, or a date not written as `YYYY-MM-DD`.
    fn edit(&self, time_zone: &TimeZone) -> Result<BookEdit, String> {
        let (old, new) = (&self.original, &self.fields);
        let changed = |pick: fn(&Fields) -> &String| pick(old) != pick(new);
        let mut edit = BookEdit::default();
        if changed(|fields| &fields.title) {
            edit.title = Some(new.title.trim().to_owned());
        }
        if changed(|fields| &fields.authors) {
            edit.authors = Some(split(&new.authors, '&'));
        }
        if changed(|fields| &fields.tags) {
            edit.tags = Some(split(&new.tags, ','));
        }
        if changed(|fields| &fields.series) {
            edit.series = text_change(&new.series);
        }
        if changed(|fields| &fields.series_index) {
            let index = new
                .series_index
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|index| index.is_finite());
            edit.series_index =
                Some(index.ok_or_else(|| format!("\"{}\" is not a number", new.series_index))?);
        }
        if changed(|fields| &fields.publisher) {
            edit.publisher = text_change(&new.publisher);
        }
        if old.rating != new.rating {
            edit.rating = Rating::from_half_stars(new.rating)
                .filter(|_| new.rating > 0)
                .map_or(FieldChange::Clear, FieldChange::Set);
        }
        if changed(|fields| &fields.languages) {
            edit.languages = Some(split(&new.languages, ','));
        }
        if changed(|fields| &fields.identifiers) {
            edit.identifiers = Some(identifiers(&new.identifiers)?);
        }
        if changed(|fields| &fields.published) {
            edit.published = published(&new.published, time_zone)?;
        }
        if changed(|fields| &fields.comments) {
            edit.comments = comments(&new.comments);
        }
        Ok(edit)
    }
}

/// A multi-line text box named by `label` for screen readers, filling the row.
fn labelled_multiline(ui: &mut Ui, label: &str, text: &mut String) {
    let response = ui.add(
        TextEdit::multiline(text)
            .desired_rows(6)
            .desired_width(f32::INFINITY),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::accesskit::Role::MultilineTextInput, true, label)
    });
}

/// The non-empty parts of `text` between `separator`s, trimmed.
fn split(text: &str, separator: char) -> Vec<String> {
    text.split(separator)
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A text field's change: cleared when blank.
fn text_change(text: &str) -> FieldChange<String> {
    match text.trim() {
        "" => FieldChange::Clear,
        text => FieldChange::Set(text.to_owned()),
    }
}

/// `type:value` pairs separated by commas.
fn identifiers(text: &str) -> Result<Vec<(String, String)>, String> {
    split(text, ',')
        .into_iter()
        .map(|pair| match pair.split_once(':') {
            Some((scheme, value)) if !scheme.trim().is_empty() => {
                Ok((scheme.trim().to_owned(), value.trim().to_owned()))
            }
            _ => Err(format!("\"{pair}\" is not written as type:value")),
        })
        .collect()
}

/// A date written as `YYYY-MM-DD`, as noon of that day in `time_zone` (so the day is the same
/// in nearby zones); blank clears it.
fn published(text: &str, time_zone: &TimeZone) -> Result<FieldChange<Timestamp>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(FieldChange::Clear);
    }
    let invalid = || format!("\"{text}\" is not a date written as YYYY-MM-DD");
    let date = Date::strptime(DATE_FORMAT, text).map_err(|_| invalid())?;
    let moment = time_zone
        .to_timestamp(date.at(12, 0, 0, 0))
        .map_err(|_| invalid())?;
    Ok(FieldChange::Set(moment))
}

/// Plain text as the HTML description Calibre stores: one paragraph per block of lines, with
/// `&`, `<` and `>` escaped; blank clears it.
fn comments(text: &str) -> FieldChange<String> {
    let paragraphs: Vec<String> = text
        .split("\n\n")
        .map(str::trim)
        .filter(|paragraph| !paragraph.is_empty())
        .map(|paragraph| {
            let escaped = paragraph
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('\n', "<br/>");
            format!("<p>{escaped}</p>")
        })
        .collect();
    if paragraphs.is_empty() {
        FieldChange::Clear
    } else {
        FieldChange::Set(paragraphs.join(""))
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::library::tests::loaded_with;

    /// An editor of a new library's only book, "Dune".
    fn dialog() -> EditDialog {
        let (_folder, loaded) = loaded_with(&["Dune"]);
        EditDialog::new(&loaded.books[0], 0, &TimeZone::UTC)
    }

    #[test]
    fn an_untouched_editor_saves_nothing() {
        let dialog = dialog();

        assert!(dialog.edit(&TimeZone::UTC).expect("valid").is_empty());
    }

    #[test]
    fn only_changed_fields_are_saved() {
        let mut dialog = dialog();
        dialog.fields.title = " Dune Messiah ".to_owned();
        dialog.fields.authors = "Frank Herbert & Brian Herbert".to_owned();
        dialog.fields.tags = "SF, , Classic".to_owned();
        dialog.fields.series = "Dune".to_owned();
        dialog.fields.series_index = "2".to_owned();
        dialog.fields.rating = 9;
        dialog.fields.identifiers = "isbn:9780441013593".to_owned();
        dialog.fields.published = "1969-10-15".to_owned();
        dialog.fields.comments = "Paul & Alia.\n\nThe <end>.".to_owned();

        let edit = dialog.edit(&TimeZone::UTC).expect("valid");

        assert_eq!(edit.title.as_deref(), Some("Dune Messiah"));
        assert_eq!(
            edit.authors,
            Some(vec!["Frank Herbert".to_owned(), "Brian Herbert".to_owned()])
        );
        assert_eq!(edit.tags, Some(vec!["SF".to_owned(), "Classic".to_owned()]));
        assert_eq!(edit.series, FieldChange::Set("Dune".to_owned()));
        assert_eq!(edit.series_index, Some(2.0));
        assert_eq!(
            edit.rating,
            FieldChange::Set(Rating::from_half_stars(9).expect("valid"))
        );
        assert_eq!(
            edit.identifiers,
            Some(vec![("isbn".to_owned(), "9780441013593".to_owned())])
        );
        let noon: Timestamp = "1969-10-15T12:00:00Z".parse().expect("valid time");
        assert_eq!(edit.published, FieldChange::Set(noon));
        assert_eq!(
            edit.comments,
            FieldChange::Set("<p>Paul &amp; Alia.</p><p>The &lt;end&gt;.</p>".to_owned())
        );
        assert_eq!(edit.publisher, FieldChange::Keep);
        assert_eq!(edit.languages, None);
    }

    #[test]
    fn unreadable_fields_are_explained() {
        let mut dialog = dialog();
        dialog.fields.series_index = "two".to_owned();
        assert!(dialog.edit(&TimeZone::UTC).is_err());

        let mut dialog = self::dialog();
        dialog.fields.identifiers = "9780441013593".to_owned();
        assert!(dialog.edit(&TimeZone::UTC).is_err());

        let mut dialog = self::dialog();
        dialog.fields.published = "15/10/1969".to_owned();
        assert!(dialog.edit(&TimeZone::UTC).is_err());
    }

    #[test]
    fn blank_fields_clear_their_values() {
        assert_eq!(text_change("  "), FieldChange::Clear);
        assert_eq!(comments("\n\n"), FieldChange::Clear);
        assert_eq!(
            published("", &TimeZone::UTC).expect("blank is valid"),
            FieldChange::Clear
        );
    }

    #[test]
    fn the_editor_saves_from_its_button() {
        let mut harness = Harness::new_ui_state(
            |ui, (dialog, decision): &mut (EditDialog, Option<Decision>)| {
                if let Some(made) = dialog.show(ui.ctx(), &TimeZone::UTC) {
                    *decision = Some(made);
                }
            },
            (dialog(), None),
        );
        harness.run();

        harness.state_mut().0.fields.title = "Children of Dune".to_owned();
        harness.get_by_label("Save").click();
        harness.run();

        let Some(Decision::Save(edit)) = &harness.state().1 else {
            panic!("expected a save, got {:?}", harness.state().1);
        };
        assert_eq!(edit.title.as_deref(), Some("Children of Dune"));
    }
}
