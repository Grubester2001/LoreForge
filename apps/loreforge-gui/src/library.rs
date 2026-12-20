//! Opening a Calibre library on a background thread, so the window keeps drawing while a large
//! library loads.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use eframe::egui;
use loreforge_core::library::calibre::{CalibreLibrary, LibraryError, OpenMode};
use loreforge_core::library::categories::{Category, categories};
use loreforge_core::library::ids::BookId;
use loreforge_core::library::model::Book;

/// An open library and every book in it.
#[derive(Debug)]
pub struct LoadedLibrary {
    /// The library itself, open for reading and writing.
    pub library: CalibreLibrary,
    /// Its books, in the library's order.
    pub books: Vec<Book>,
    /// The tag browser's categories of those books.
    pub categories: Vec<Category>,
    /// How far through each book read in LoreForge reading has got, from 0 to 1.
    pub progress: HashMap<BookId, f32>,
}

/// What the window knows about its library.
#[derive(Debug, Default)]
pub enum LibraryState {
    /// No library has been opened.
    #[default]
    Closed,
    /// A library is being opened in the background.
    Loading {
        /// The library's folder.
        root: PathBuf,
        /// Where the background thread sends the outcome.
        outcome: Receiver<Result<LoadedLibrary, String>>,
    },
    /// A library is open. (Boxed, so the other states stay small: a `Box` keeps the large
    /// value on the heap and only a pointer in the enum.)
    Open(Box<LoadedLibrary>),
    /// A library could not be opened.
    Failed {
        /// The library's folder.
        root: PathBuf,
        /// Why, with every cause.
        message: String,
    },
}

impl LibraryState {
    /// Start opening the library at `root` on a background thread. Whatever was open before is
    /// closed (its pending backups are written first).
    ///
    /// # Arguments
    ///
    /// * `root` - The library's folder, the one holding `metadata.db`.
    /// * `ctx` - The window's egui context, asked to redraw once the library is ready.
    ///
    /// # Returns
    ///
    /// The [`LibraryState::Loading`] state, or [`LibraryState::Failed`] if no thread could be
    /// started.
    pub fn open(root: PathBuf, ctx: &egui::Context) -> Self {
        let (sender, outcome) = mpsc::channel();
        let thread_root = root.clone();
        // An `egui::Context` is a shared handle (like an `Arc`), so the clone refers to the
        // same window.
        let ctx = ctx.clone();
        let spawned = thread::Builder::new()
            .name("library-loader".to_owned())
            // `move` hands the closure its own copies of the variables it uses, as a Python
            // thread target would capture them; the thread then owns them.
            .spawn(move || {
                let started = std::time::Instant::now();
                let loaded = load(&thread_root).map_err(|error| describe(&error));
                match &loaded {
                    Ok(loaded) => tracing::info!(
                        books = loaded.books.len(),
                        elapsed_ms = started.elapsed().as_millis(),
                        "library opened"
                    ),
                    Err(message) => tracing::warn!(%message, "library could not be opened"),
                }
                // The window may have opened another library meanwhile and dropped the
                // receiver; the result is then simply not needed.
                let _ = sender.send(loaded);
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => Self::Loading { root, outcome },
            Err(error) => Self::Failed {
                root,
                message: format!("could not start loading: {error}"),
            },
        }
    }

    /// Take the background thread's outcome if it has arrived, moving from
    /// [`LibraryState::Loading`] to [`LibraryState::Open`] or [`LibraryState::Failed`].
    ///
    /// # Returns
    ///
    /// Whether a library has just opened.
    pub fn poll(&mut self) -> bool {
        let Self::Loading { root, outcome } = self else {
            return false;
        };
        let next = match outcome.try_recv() {
            Ok(Ok(loaded)) => Self::Open(Box::new(loaded)),
            Ok(Err(message)) => Self::Failed {
                root: root.clone(),
                message,
            },
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Self::Failed {
                root: root.clone(),
                message: "the loading thread stopped unexpectedly".to_owned(),
            },
        };
        *self = next;
        matches!(self, Self::Open(_))
    }

    /// The open library's books, or `None` while no library is open.
    #[must_use]
    pub fn books(&self) -> Option<&[Book]> {
        match self {
            Self::Open(loaded) => Some(&loaded.books),
            Self::Closed | Self::Loading { .. } | Self::Failed { .. } => None,
        }
    }
}

/// Open the library at `root` and read all its books.
fn load(root: &Path) -> Result<LoadedLibrary, LibraryError> {
    let mut library = CalibreLibrary::open(root, OpenMode::ReadWrite)?;
    let books = library.books()?;
    let categories = categories(&books);
    // Without it the library still opens; the books only show no progress.
    let progress = library.reading_progress().unwrap_or_else(|error| {
        tracing::warn!(error = %describe(&error), "reading progress is unavailable");
        HashMap::new()
    });
    Ok(LoadedLibrary {
        library,
        books,
        categories,
        progress,
    })
}

/// `error` and each of its causes, joined with ": ".
pub fn describe(error: &dyn std::error::Error) -> String {
    // `successors` walks the chain of causes, like following `__cause__` in Python.
    std::iter::successors(Some(error), |error| error.source())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}

#[cfg(test)]
pub mod tests {
    use std::time::{Duration, Instant};

    use loreforge_core::library::calibre::{DATABASE_FILE, Duplicates};
    use loreforge_core::library::import::NewBook;

    use super::*;

    /// Calibre's own tables and triggers, from the core crate's test fixtures.
    const CALIBRE_SCHEMA: &str =
        include_str!("../../../crates/loreforge-core/tests/fixtures/calibre_core_schema.sql");

    /// A Calibre library in a new temporary folder holding books with `titles`, one plain text
    /// file each.
    pub fn library_with(titles: &[&str]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().expect("temp dir");
        let database =
            rusqlite::Connection::open(folder.path().join(DATABASE_FILE)).expect("create db");
        database
            .execute_batch(CALIBRE_SCHEMA)
            .expect("the fixture schema is valid SQL");
        drop(database);
        let books: Vec<NewBook> = titles
            .iter()
            .enumerate()
            .map(|(number, title)| {
                let file = folder.path().join(format!("book{number}.txt"));
                std::fs::write(&file, title).expect("write the book file");
                NewBook {
                    title: (*title).to_owned(),
                    authors: vec!["Test Author".to_owned()],
                    files: vec![file],
                    ..NewBook::default()
                }
            })
            .collect();
        let mut library =
            CalibreLibrary::open(folder.path(), OpenMode::ReadWrite).expect("open the library");
        for outcome in library
            .add_books(&books, Duplicates::Add)
            .expect("add the books")
        {
            outcome.expect("each book is added");
        }
        folder
    }

    /// A new library with `titles`, loaded, with the folder that holds it (deleted when the
    /// folder value is dropped, so keep it alive alongside).
    pub fn loaded_with(titles: &[&str]) -> (tempfile::TempDir, LoadedLibrary) {
        let folder = library_with(titles);
        let loaded = load(folder.path()).expect("load the library");
        (folder, loaded)
    }

    /// Poll `state` until it has stopped loading, for at most ten seconds.
    pub fn wait_until_loaded(state: &mut LibraryState) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while matches!(state, LibraryState::Loading { .. }) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
            let _opened = state.poll();
        }
    }

    #[test]
    fn a_library_opens_in_the_background() {
        let folder = library_with(&["Dune", "Emma"]);
        let mut state = LibraryState::open(folder.path().to_owned(), &egui::Context::default());

        wait_until_loaded(&mut state);

        let titles: Vec<&str> = state
            .books()
            .expect("the library is open")
            .iter()
            .map(|book| book.title.as_str())
            .collect();
        assert_eq!(titles.len(), 2);
        assert!(titles.contains(&"Dune") && titles.contains(&"Emma"));
    }

    #[test]
    fn a_folder_without_a_library_fails_with_its_cause() {
        let folder = tempfile::tempdir().expect("temp dir");
        let mut state = LibraryState::open(folder.path().to_owned(), &egui::Context::default());

        wait_until_loaded(&mut state);

        let LibraryState::Failed { root, message } = &state else {
            panic!("expected a failure, got {state:?}");
        };
        assert_eq!(root, folder.path());
        assert_ne!(message, "");
        assert!(state.books().is_none());
    }
}
