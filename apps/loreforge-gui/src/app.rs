//! The top-level LoreForge window.

use std::path::PathBuf;

use eframe::egui::{self, CentralPanel, MenuBar, Panel, Ui};

use loreforge_core::library::calibre::BookEdit;
use loreforge_core::library::categories::categories;
use loreforge_core::library::ids::BookId;

use crate::add_books::{AddedBooks, add_books};
use crate::book_list::{BookList, View};
use crate::covers::CoverCache;
use crate::details::{self, Request};
use crate::edit_dialog::{Decision, EditDialog};
use crate::jobs::Jobs;
use crate::library::{LibraryState, describe};
use crate::preferences::Preferences;
use crate::reader::{Reader, ReaderSettings};
use crate::shortcuts::{self, Action};
use crate::tag_browser::TagBrowser;
use crate::theme::Theme;

/// Smallest zoom factor reachable with Ctrl + scroll-wheel.
pub const MIN_ZOOM: f32 = 0.5;
/// Largest zoom factor reachable with Ctrl + scroll-wheel.
pub const MAX_ZOOM: f32 = 3.0;

/// State of the main window.
#[derive(Debug, Default)]
pub struct LoreForgeApp {
    theme: Theme,
    /// Theme last pushed into the egui context; `None` until the first frame.
    applied_theme: Option<Theme>,
    /// The library shown, if any.
    library: LibraryState,
    /// What the book list shows of the open library.
    book_list: BookList,
    /// The open library's categories.
    tag_browser: TagBrowser,
    /// The open library's cover thumbnails, for the grid and the details panel.
    covers: CoverCache,
    /// The metadata editor, while it is open.
    edit_dialog: Option<EditDialog>,
    /// The book reader's window, while it is open.
    reader: Option<Reader>,
    /// How the reader shows text, as it was last left.
    reader_settings: ReaderSettings,
    /// Background jobs, and the panel listing them.
    jobs: Jobs<JobOutput>,
    /// Where preferences are kept, if anywhere (tests keep none).
    preferences_path: Option<PathBuf>,
    /// The preferences as last saved.
    saved: Preferences,
}

/// What a finished job hands back to the window.
#[derive(Debug)]
enum JobOutput {
    /// Books were added to a library.
    BooksAdded(AddedBooks),
}

impl LoreForgeApp {
    /// A window set up from the preferences at `path` (defaults if there are none), saving
    /// changes back there.
    ///
    /// # Arguments
    ///
    /// * `path` - The preferences file, or `None` to keep no preferences.
    /// * `ctx` - The window's egui context, given the saved zoom.
    #[must_use]
    pub fn with_preferences(path: Option<PathBuf>, ctx: &egui::Context) -> Self {
        let saved = path
            .as_deref()
            .map_or_else(Preferences::default, Preferences::load);
        ctx.set_zoom_factor(saved.zoom.clamp(MIN_ZOOM, MAX_ZOOM));
        let mut app = Self {
            theme: saved.theme,
            reader_settings: saved.reader.checked(),
            preferences_path: path,
            ..Self::default()
        };
        app.book_list.set_view(if saved.cover_grid {
            View::Grid
        } else {
            View::Table
        });
        app.saved = saved;
        app
    }

    /// Open the library that was open when the window last closed, if there was one.
    ///
    /// # Arguments
    ///
    /// * `ctx` - The window's egui context, redrawn once the library is ready.
    pub fn open_last_library(&mut self, ctx: &egui::Context) {
        if let Some(root) = self.saved.last_library.clone() {
            self.open_library(root, ctx);
        }
    }

    /// Start opening the Calibre library at `root` in the background, closing any open one.
    ///
    /// # Arguments
    ///
    /// * `root` - The library's folder, the one holding `metadata.db`.
    /// * `ctx` - The window's egui context, redrawn once the library is ready.
    pub fn open_library(&mut self, root: PathBuf, ctx: &egui::Context) {
        tracing::info!(root = %root.display(), "opening library");
        self.library = LibraryState::open(root, ctx);
    }

    /// Draw one frame of the window into `ui`.
    ///
    /// Kept separate from [`eframe::App::ui`] so tests can drive it with `egui_kittest`
    /// without creating a real window.
    ///
    /// # Arguments
    ///
    /// * `ui` - The root UI region of the window.
    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.applied_theme != Some(self.theme) {
            self.theme.apply(&ctx);
            self.applied_theme = Some(self.theme);
        }
        apply_scroll_zoom(&ctx);
        if self.library.poll()
            && let LibraryState::Open(loaded) = &self.library
        {
            let view = self.book_list.view();
            self.book_list = BookList::new(&loaded.books);
            self.book_list.set_view(view);
            self.tag_browser = TagBrowser::new(&loaded.categories);
            self.covers = CoverCache::default();
            self.edit_dialog = None;
        }
        self.covers.begin_frame(&ctx);
        for (_, output) in self.jobs.poll() {
            self.apply(output);
        }
        // The editor is modal: the keys belong to it while it is open.
        if self.edit_dialog.is_none() {
            for action in shortcuts::pressed(&ctx) {
                self.act(action, &ctx);
            }
        }

        Panel::top("menu_bar").show(ui, |ui| {
            MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    let open_library = egui::Button::new("Open Library…")
                        .shortcut_text(shortcuts::label(&ctx, Action::OpenLibrary));
                    if ui.add(open_library).clicked() {
                        self.choose_library(&ctx);
                    }
                    let open = matches!(self.library, LibraryState::Open(_));
                    let add = egui::Button::new("Add Books…")
                        .shortcut_text(shortcuts::label(&ctx, Action::AddBooks));
                    if ui.add_enabled(open, add).clicked() {
                        self.choose_books(&ctx);
                    }
                });
                ui.menu_button("View", |ui| self.view_menu(ui));
            });
        });
        Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(books) = self.library.books() {
                    ui.label(shown_count(self.book_list.shown(), books.len()));
                    ui.separator();
                }
                ui.label(format!("Zoom {:.0}%", ctx.zoom_factor() * 100.0));
                ui.separator();
                if ui
                    .button(format!("Jobs: {}", self.jobs.running()))
                    .clicked()
                {
                    self.jobs.toggle_panel();
                }
            });
        });
        if let LibraryState::Open(loaded) = &self.library {
            Panel::left("tag_browser")
                .resizable(true)
                .default_size(220.0)
                .show(ui, |ui| {
                    if let Some(search) = self.tag_browser.show(ui, &loaded.categories) {
                        self.book_list.set_search(search, &loaded.books);
                    }
                });
            if let Some((position, book)) = self.book_list.selected_book(&loaded.books) {
                let time_zone = self.book_list.time_zone();
                let request = Panel::right("book_details")
                    .resizable(true)
                    .default_size(260.0)
                    .show(ui, |ui| {
                        details::show(ui, loaded, book, &mut self.covers, time_zone)
                    })
                    .inner;
                match request {
                    Some(Request::Edit) => {
                        self.edit_dialog = Some(EditDialog::new(book, position, time_zone));
                    }
                    Some(Request::Read) => self.read_selected(&ctx),
                    None => {}
                }
            }
        }
        CentralPanel::default().show(ui, |ui| self.library_view(ui));
        self.edit_dialog_frame(&ctx);
        self.jobs.show_panel(&ctx);
        self.reader_frame(&ctx);
        // The zoom is saved too when the window is about to close.
        let closing = ctx.input(|input| input.viewport().close_requested());
        self.save_preferences_if_changed(&ctx, closing);
    }

    /// Do what a shortcut asks.
    fn act(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::OpenLibrary => self.choose_library(ctx),
            Action::AddBooks => {
                if matches!(self.library, LibraryState::Open(_)) {
                    self.choose_books(ctx);
                }
            }
            Action::EditMetadata => self.edit_selected(),
            Action::ReadBook => self.read_selected(ctx),
            Action::FocusSearch => self.book_list.focus_search(),
            Action::ToggleView => self.book_list.set_view(match self.book_list.view() {
                View::Table => View::Grid,
                View::Grid => View::Table,
            }),
            Action::ToggleJobs => self.jobs.toggle_panel(),
            Action::SelectPrevious => self.book_list.select_relative(-1),
            Action::SelectNext => self.book_list.select_relative(1),
        }
    }

    /// Open the metadata editor for the selected book, if one is selected.
    fn edit_selected(&mut self) {
        let LibraryState::Open(loaded) = &self.library else {
            return;
        };
        if let Some((position, book)) = self.book_list.selected_book(&loaded.books) {
            self.edit_dialog = Some(EditDialog::new(book, position, self.book_list.time_zone()));
        }
    }

    /// Open the selected book in the reader (in the format it prefers, see
    /// [`crate::reader::readable_format`]), replacing any book already open there.
    fn read_selected(&mut self, ctx: &egui::Context) {
        let LibraryState::Open(loaded) = &self.library else {
            return;
        };
        let Some((_, book)) = self.book_list.selected_book(&loaded.books) else {
            return;
        };
        let Some((format, path)) = crate::reader::readable_format(book)
            .and_then(|format| Some((format, loaded.library.file_path(book, format)?)))
        else {
            return;
        };
        // Without them the book can still be read, only not bookmarked.
        let annotations = loaded
            .library
            .annotations(book.id, format)
            .inspect_err(|error| {
                tracing::warn!(error = %crate::library::describe(error), "bookmarks are unavailable");
            })
            .ok();
        // Copied out, as `book` borrows the library that finishing the open book updates.
        let title = book.title.clone();
        // The book open before, if any, keeps where it was.
        self.finish_reading();
        match Reader::open(path, &title, annotations, self.reader_settings, ctx) {
            Ok(reader) => self.reader = Some(reader),
            Err(error) => tracing::error!(%error, "could not start the reader"),
        }
    }

    /// Show the reader's window, if a book is open in it, dropping it once it is closed.
    fn reader_frame(&mut self, ctx: &egui::Context) {
        if let Some(reader) = &mut self.reader {
            reader.show(ctx);
            self.reader_settings = reader.settings();
            if !reader.is_open() {
                self.finish_reading();
            }
        }
    }

    /// Close the reader, if a book is open in it, noting how far through the book it got.
    fn finish_reading(&mut self) {
        let finished = self.reader.take().and_then(|mut reader| reader.finish());
        if let (Some((book, fraction)), LibraryState::Open(loaded)) = (finished, &mut self.library)
        {
            loaded.progress.insert(book, fraction);
        }
    }

    /// The preferences as the window now stands.
    fn preferences(&self, ctx: &egui::Context) -> Preferences {
        let last_library = match &self.library {
            LibraryState::Open(loaded) => Some(loaded.library.root().to_owned()),
            LibraryState::Loading { root, .. } => Some(root.clone()),
            LibraryState::Closed | LibraryState::Failed { .. } => self.saved.last_library.clone(),
        };
        Preferences {
            theme: self.theme,
            zoom: ctx.zoom_factor(),
            last_library,
            cover_grid: self.book_list.view() == View::Grid,
            reader: self.reader_settings,
        }
    }

    /// Save the preferences if they changed. The zoom changes with every step of the scroll
    /// wheel, so on its own it is saved only when `with_zoom` is set (as the window closes).
    fn save_preferences_if_changed(&mut self, ctx: &egui::Context, with_zoom: bool) {
        let Some(path) = &self.preferences_path else {
            return;
        };
        let mut current = self.preferences(ctx);
        if !with_zoom {
            current.zoom = self.saved.zoom;
        }
        if current == self.saved {
            return;
        }
        match current.save(path) {
            Ok(()) => self.saved = current,
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "preferences not saved");
                // Remember them anyway, so a failing disk is not retried every frame.
                self.saved = current;
            }
        }
    }

    /// Start a job adding the books made of `files` to the open library.
    ///
    /// # Arguments
    ///
    /// * `files` - The book files; files differing only in extension make one book.
    /// * `ctx` - The window's egui context, redrawn as the job progresses.
    pub fn add_books(&mut self, files: Vec<PathBuf>, ctx: &egui::Context) {
        let LibraryState::Open(loaded) = &self.library else {
            return;
        };
        let root = loaded.library.root().to_owned();
        let name = match files.len() {
            1 => "Add 1 file".to_owned(),
            count => format!("Add {count} files"),
        };
        self.jobs.spawn(name, ctx, move |job| {
            add_books(&root, files, job).map(|done| crate::jobs::Done {
                summary: done.summary,
                output: JobOutput::BooksAdded(done.output),
            })
        });
    }

    /// Ask for book files with the system's file picker, and add them.
    fn choose_books(&mut self, ctx: &egui::Context) {
        if let Some(files) = rfd::FileDialog::new().set_title("Add books").pick_files() {
            self.add_books(files, ctx);
        }
    }

    /// Act on a finished job's result.
    fn apply(&mut self, output: JobOutput) {
        match output {
            JobOutput::BooksAdded(added) => self.show_added(&added),
        }
    }

    /// Load books a job added and show them, if their library is still the open one.
    fn show_added(&mut self, added: &AddedBooks) {
        let LibraryState::Open(loaded) = &mut self.library else {
            return;
        };
        if loaded.library.root() != added.root || added.ids.is_empty() {
            return;
        }
        for &id in &added.ids {
            match loaded.library.book(id) {
                Ok(book) => loaded.books.push(book),
                Err(error) => {
                    let error = describe(&error);
                    tracing::warn!(book = id.get(), %error, "added book not loaded");
                }
            }
        }
        loaded.categories = categories(&loaded.books);
        self.tag_browser.refresh(&loaded.categories);
        self.book_list.refresh(&loaded.books);
    }

    /// Draw the metadata editor if it is open, and save or close it as decided.
    fn edit_dialog_frame(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.edit_dialog else {
            return;
        };
        match dialog.show(ctx, self.book_list.time_zone()) {
            None => {}
            Some(Decision::Cancel) => self.edit_dialog = None,
            Some(Decision::Save(edit)) => {
                let (book, position) = (dialog.book(), dialog.position());
                match self.save_edit(book, position, &edit) {
                    Ok(()) => self.edit_dialog = None,
                    Err(message) => {
                        if let Some(dialog) = &mut self.edit_dialog {
                            dialog.set_error(message);
                        }
                    }
                }
            }
        }
    }

    /// Save `edit` to the book at `position`, then show the book's new values everywhere.
    ///
    /// # Errors
    ///
    /// Returns why the library refused the change; nothing is changed then.
    fn save_edit(&mut self, book: BookId, position: usize, edit: &BookEdit) -> Result<(), String> {
        let LibraryState::Open(loaded) = &mut self.library else {
            return Err("the library is no longer open".to_owned());
        };
        loaded
            .library
            .edit_book(book, edit)
            .map_err(|error| describe(&error))?;
        let fresh = loaded
            .library
            .book(book)
            .map_err(|error| describe(&error))?;
        if let Some(slot) = loaded.books.get_mut(position) {
            *slot = fresh;
        }
        loaded.categories = categories(&loaded.books);
        self.tag_browser.refresh(&loaded.categories);
        self.book_list.refresh(&loaded.books);
        tracing::info!(book = book.get(), "metadata saved");
        Ok(())
    }

    /// Ask for a library folder with the system's folder picker, and open it.
    fn choose_library(&mut self, ctx: &egui::Context) {
        // The picker blocks this frame until it closes, like any modal dialog.
        if let Some(root) = rfd::FileDialog::new()
            .set_title("Open a Calibre library")
            .pick_folder()
        {
            self.open_library(root, ctx);
        }
    }

    /// The central area: what the library state calls for.
    fn library_view(&mut self, ui: &mut Ui) {
        // The match borrows the state, so a click is noted and acted on after it.
        let mut choose = false;
        match &self.library {
            LibraryState::Closed => {
                ui.heading("LoreForge");
                ui.label("No library is open.");
                choose = ui.button("Open Library…").clicked();
            }
            LibraryState::Loading { root, .. } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Opening {}…", root.display()));
                });
            }
            LibraryState::Open(loaded) => {
                ui.heading(library_name(loaded.library.root()));
                if self.book_list.show(ui, loaded, &mut self.covers) {
                    // A search typed by hand replaces the tag browser's.
                    self.tag_browser.clear_active();
                }
            }
            LibraryState::Failed { root, message } => {
                ui.heading("The library could not be opened");
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    format!("{}: {message}", root.display()),
                );
                choose = ui.button("Open Another Library…").clicked();
            }
        }
        if choose {
            let ctx = ui.ctx().clone();
            self.choose_library(&ctx);
        }
    }

    fn view_menu(&mut self, ui: &mut Ui) {
        ui.label("Theme");
        for theme in Theme::ALL {
            ui.radio_value(&mut self.theme, theme, theme.label());
        }
        ui.separator();
        egui::gui_zoom::zoom_menu_buttons(ui);
    }
}

impl eframe::App for LoreForgeApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

/// "1 book" or "N books".
fn book_count(count: usize) -> String {
    if count == 1 {
        "1 book".to_owned()
    } else {
        format!("{count} books")
    }
}

/// "N books", or "M of N books" while a search hides some.
fn shown_count(shown: usize, total: usize) -> String {
    if shown == total {
        book_count(total)
    } else {
        format!("{shown} of {}", book_count(total))
    }
}

/// The name shown for the library at `root`: its folder's name, or the whole path for a root
/// folder such as `C:\`.
fn library_name(root: &std::path::Path) -> String {
    root.file_name().map_or_else(
        || root.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Apply this frame's Ctrl + scroll-wheel (or trackpad pinch) to the window's zoom factor.
///
/// egui already handles Ctrl +, Ctrl - and Ctrl 0 by itself; scrolling has to be wired here.
fn apply_scroll_zoom(ctx: &egui::Context) {
    let delta = ctx.input(egui::InputState::zoom_delta);
    if (delta - 1.0).abs() > f32::EPSILON {
        ctx.set_zoom_factor((ctx.zoom_factor() * delta).clamp(MIN_ZOOM, MAX_ZOOM));
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase, Visuals, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    fn harness() -> Harness<'static, LoreForgeApp> {
        let mut harness = Harness::new_ui_state(|ui, app| app.show(ui), LoreForgeApp::default());
        harness.run();
        harness
    }

    fn ctrl_scroll(harness: &mut Harness<'_, LoreForgeApp>, lines: f32) {
        harness.event(Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, lines),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::COMMAND,
        });
        harness.run();
    }

    /// Open the library at `root` in `harness` and draw frames until it has loaded.
    fn open_and_wait(harness: &mut Harness<'_, LoreForgeApp>, root: &std::path::Path) {
        let ctx = harness.ctx.clone();
        harness.state_mut().open_library(root.to_owned(), &ctx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while matches!(harness.state().library, LibraryState::Loading { .. })
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
            // One frame at a time: the spinner shown while loading keeps asking for frames, so
            // `run`, which waits for the window to settle, could give up under load.
            harness.step();
        }
        harness.run();
    }

    #[test]
    fn starts_without_a_library() {
        let harness = harness();

        harness.get_by_label("No library is open.");
        assert!(harness.state().library.books().is_none());
    }

    #[test]
    fn an_opened_library_shows_its_name_and_book_count() {
        let folder = crate::library::tests::library_with(&["Dune", "Emma"]);
        let mut harness = harness();

        open_and_wait(&mut harness, folder.path());

        let name = library_name(folder.path());
        harness.get_by_label(&name);
        harness.get_by_label("2 books");
        harness.get_by_label("Dune");
        harness.get_by_label("Emma");
    }

    #[test]
    fn the_tag_browser_searches_the_book_list() {
        let folder = crate::library::tests::library_with(&["Dune", "Emma"]);
        let mut harness = harness();
        open_and_wait(&mut harness, folder.path());

        harness.get_by_label("Authors (1)").click();
        harness.run();
        harness.get_by_label("Test Author (2)").click();
        harness.run();

        assert_eq!(
            harness.state().book_list.search(),
            r#"authors:"=Test Author""#
        );
        assert_eq!(harness.state().book_list.shown(), 2);
    }

    #[test]
    fn a_book_is_edited_from_its_details() {
        let folder = crate::library::tests::library_with(&["Dune", "Emma"]);
        let mut harness = harness();
        open_and_wait(&mut harness, folder.path());

        harness.get_by_label("Dune").click();
        harness.run();
        harness.get_by_label("Edit metadata").click();
        harness.run();
        let title = harness.get_by_role_and_label(egui::accesskit::Role::TextInput, "Title");
        title.click();
        harness.run();
        harness
            .get_by_role_and_label(egui::accesskit::Role::TextInput, "Title")
            .type_text(" Messiah");
        harness.run();
        harness.get_by_label("Save").click();
        harness.run();

        assert!(harness.state().edit_dialog.is_none(), "the editor closes");
        let LibraryState::Open(loaded) = &harness.state().library else {
            panic!("the library is open");
        };
        let saved: Vec<String> = loaded
            .library
            .books()
            .expect("read the library")
            .into_iter()
            .map(|book| book.title)
            .collect();
        assert!(saved.contains(&"Dune Messiah".to_owned()), "{saved:?}");
        assert!(loaded.books.iter().any(|book| book.title == "Dune Messiah"));
        harness
            .get_all_by_label("Dune Messiah")
            .next()
            .expect("shown");
    }

    #[test]
    fn added_books_appear_in_the_list() {
        let folder = crate::library::tests::library_with(&["Dune"]);
        let inbox = tempfile::tempdir().expect("temp dir");
        let file = inbox.path().join("Emma.txt");
        std::fs::write(&file, "Emma").expect("write a book");
        let mut harness = harness();
        open_and_wait(&mut harness, folder.path());

        let ctx = harness.ctx.clone();
        harness.state_mut().add_books(vec![file], &ctx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while harness.state().jobs.running() > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
            harness.step();
        }
        harness.step();
        harness.run();

        harness.get_by_label("2 books");
        harness.get_by_label("Emma");
        harness.get_by_label("Jobs: 0").click();
        harness.run();
        harness.get_by_label("Added 1 book");
    }

    #[test]
    fn preferences_are_saved_and_restored() {
        let folder = crate::library::tests::library_with(&["Dune"]);
        let settings = tempfile::tempdir().expect("temp dir");
        let path = settings.path().join("preferences.json");
        let app = LoreForgeApp::with_preferences(Some(path.clone()), &egui::Context::default());
        let mut harness = Harness::new_ui_state(|ui, app| app.show(ui), app);
        harness.run();
        open_and_wait(&mut harness, folder.path());

        harness.get_by_label("View").click();
        harness.run();
        harness.get_by_label("Dark Blue").click();
        harness.run();

        let saved = Preferences::load(&path);
        assert_eq!(saved.theme, Theme::DarkBlue);
        assert_eq!(saved.last_library.as_deref(), Some(folder.path()));

        let ctx = egui::Context::default();
        let mut restarted = LoreForgeApp::with_preferences(Some(path), &ctx);
        restarted.open_last_library(&ctx);
        assert_eq!(restarted.theme, Theme::DarkBlue);
        assert!(matches!(restarted.library, LibraryState::Loading { .. }));
    }

    #[test]
    fn shortcuts_select_edit_and_switch_views() {
        let folder = crate::library::tests::library_with(&["Dune", "Emma"]);
        let mut harness = harness();
        open_and_wait(&mut harness, folder.path());

        harness.key_press(egui::Key::ArrowDown);
        harness.run();
        let LibraryState::Open(loaded) = &harness.state().library else {
            panic!("the library is open");
        };
        assert!(
            harness
                .state()
                .book_list
                .selected_book(&loaded.books)
                .is_some()
        );

        harness.key_press_modifiers(Modifiers::COMMAND, egui::Key::G);
        harness.run();
        assert_eq!(harness.state().book_list.view(), View::Grid);

        harness.key_press(egui::Key::E);
        harness.run();
        assert!(harness.state().edit_dialog.is_some(), "E opens the editor");
    }

    #[test]
    fn v_opens_the_selected_books_epub_in_the_reader() {
        let folder = crate::library::tests::library_with(&["Dune"]);
        // Give the book an EPUB beside its text file, as Calibre would store one.
        let database = rusqlite::Connection::open(folder.path().join("metadata.db"))
            .expect("open the database");
        let (path, name): (String, String) = database
            .query_row(
                "SELECT books.path, data.name FROM books JOIN data ON data.book = books.id",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("the book and its file");
        database
            .execute(
                "INSERT INTO data (book, format, uncompressed_size, name) \
                 VALUES (1, 'EPUB', 1, ?1)",
                [&name],
            )
            .expect("add the EPUB format");
        drop(database);
        let epub = folder.path().join(path).join(format!("{name}.epub"));
        crate::reader::tests::write_epub(&epub, &[crate::reader::tests::SHORT]);
        let mut harness = harness();
        open_and_wait(&mut harness, folder.path());
        harness.key_press(egui::Key::ArrowDown);
        harness.run();

        harness.key_press(egui::Key::V);
        harness.step();
        assert!(harness.state().reader.is_some(), "V opens the reader");
        // The toolbar gains the chapter count once the book is open, moving its buttons, so
        // wait for it before clicking one.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while harness.query_by_label("Chapter 1 of 1").is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the book never opened"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
            harness.step();
        }

        harness.get_by_label("Close").click();
        harness.step();
        assert!(
            harness.state().reader.is_none(),
            "closing the reader drops it"
        );
    }

    #[test]
    fn typing_in_the_search_box_does_not_trigger_shortcuts() {
        let folder = crate::library::tests::library_with(&["Dune"]);
        let mut harness = harness();
        open_and_wait(&mut harness, folder.path());
        harness.key_press(egui::Key::ArrowDown);
        harness.run();

        harness.key_press_modifiers(Modifiers::COMMAND, egui::Key::F);
        harness.run();
        harness.key_press(egui::Key::E);
        harness.run();

        assert!(harness.state().edit_dialog.is_none());
    }

    #[test]
    fn a_library_being_opened_says_so() {
        let folder = crate::library::tests::library_with(&["Dune"]);
        let mut harness = harness();
        let ctx = harness.ctx.clone();

        harness
            .state_mut()
            .open_library(folder.path().to_owned(), &ctx);
        harness.step();

        // The loader may already be done on a fast machine; either state is drawn correctly.
        match harness.state().library {
            LibraryState::Loading { .. } => {
                harness.get_by_label(&format!("Opening {}…", folder.path().display()));
            }
            _ => {
                harness.get_by_label("1 book");
            }
        }
    }

    #[test]
    fn every_view_draws_in_every_theme() {
        let folder = crate::library::tests::library_with(&["Dune", "Emma"]);
        let mut harness = harness();
        open_and_wait(&mut harness, folder.path());
        harness.get_by_label("Authors (1)").click();
        harness.run();
        harness.key_press(egui::Key::ArrowDown);
        harness.run();
        harness.key_press_modifiers(Modifiers::COMMAND, egui::Key::G);
        harness.run();
        harness.key_press_modifiers(Modifiers::COMMAND, egui::Key::J);
        harness.run();
        harness.key_press(egui::Key::E);
        harness.run();

        for theme in Theme::ALL {
            harness.state_mut().theme = theme;
            // Each frame also checks that every widget has a name for screen readers.
            harness.run();
            // The details panel's button and the open editor's heading.
            assert_eq!(harness.get_all_by_label("Edit metadata").count(), 2);
            harness.get_by_label("Jobs");
            harness.get_by_label("Test Author (2)");
            assert_eq!(
                harness.ctx.global_style().visuals.panel_fill,
                theme.visuals().panel_fill
            );
        }
    }

    #[test]
    fn a_library_that_cannot_be_opened_is_reported() {
        let folder = tempfile::tempdir().expect("temp dir");
        let mut harness = harness();

        open_and_wait(&mut harness, folder.path());

        harness.get_by_label("The library could not be opened");
        harness.get_by_label("Open Another Library…");
    }

    #[test]
    fn book_counts_read_naturally() {
        assert_eq!(book_count(0), "0 books");
        assert_eq!(book_count(1), "1 book");
        assert_eq!(book_count(12_000), "12000 books");
        assert_eq!(shown_count(5, 5), "5 books");
        assert_eq!(shown_count(2, 5), "2 of 5 books");
    }

    #[test]
    fn starts_in_dark_theme() {
        let harness = harness();

        assert_eq!(harness.state().theme, Theme::Dark);
        assert_eq!(harness.ctx.theme(), egui::Theme::Dark);
        assert_eq!(
            harness.ctx.global_style().visuals.panel_fill,
            Visuals::dark().panel_fill
        );
    }

    #[test]
    fn view_menu_switches_theme() {
        let mut harness = harness();

        harness.get_by_label("View").click();
        harness.run();
        harness.get_by_label("Dark Blue").click();
        harness.run();

        assert_eq!(harness.state().theme, Theme::DarkBlue);
        assert_eq!(
            harness.ctx.global_style().visuals.panel_fill,
            Theme::DarkBlue.visuals().panel_fill
        );
    }

    #[test]
    fn ctrl_scroll_up_zooms_in_and_down_zooms_out() {
        let mut harness = harness();

        ctrl_scroll(&mut harness, 1.0);
        let zoomed_in = harness.ctx.zoom_factor();
        ctrl_scroll(&mut harness, -2.0);
        let zoomed_out = harness.ctx.zoom_factor();

        assert!(zoomed_in > 1.0, "{zoomed_in}");
        assert!(zoomed_out < zoomed_in, "{zoomed_out}");
    }

    #[test]
    fn ctrl_scroll_zoom_is_clamped() {
        let mut harness = harness();

        (0..50).for_each(|_| ctrl_scroll(&mut harness, 10.0));

        assert!(harness.ctx.zoom_factor() <= MAX_ZOOM);
    }

    #[test]
    fn plain_scroll_does_not_zoom() {
        let mut harness = harness();

        harness.event(Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, 3.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        });
        harness.run();

        assert!((harness.ctx.zoom_factor() - 1.0).abs() < f32::EPSILON);
    }
}
