//! The "Add books" job: read each book's metadata from its files, on every core, then add the
//! books to the library one by one, skipping duplicates, as Calibre's Add books does.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use loreforge_core::library::calibre::{AddOutcome, CalibreLibrary, Duplicates, OpenMode};
use loreforge_core::library::ids::BookId;
use loreforge_core::library::import::{FileNamePattern, group_paths};
use loreforge_formats::ReadContext;
use loreforge_formats::import::read_book;
use rayon::prelude::*;

use crate::jobs::{Done, JobContext};
use crate::library::describe;

/// Books added to a library by a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedBooks {
    /// The library they were added to.
    pub root: PathBuf,
    /// Their ids, in the order they were added.
    pub ids: Vec<BookId>,
}

/// Add the books made of `files` to the library at `root`. Files with the same name and
/// different extensions make one book, as in Calibre.
///
/// The job counts two steps per book: reading its metadata, then adding it. It stops between
/// books when asked, keeping those already added.
///
/// # Arguments
///
/// * `root` - The library's folder. The job opens its own connection to it, as the window's
///   stays free for drawing; SQLite's locking keeps the two apart.
/// * `files` - The book files chosen.
/// * `job` - Progress and stop requests.
///
/// # Errors
///
/// Returns why the library could not be opened or written.
pub fn add_books(
    root: &Path,
    files: Vec<PathBuf>,
    job: &JobContext,
) -> Result<Done<AddedBooks>, String> {
    let groups = group_paths(files);
    job.set_total(groups.len() * 2);
    let context = ReadContext::now();
    let pattern = FileNamePattern::default();
    // Reading files is the slow part, so it runs on every core.
    let books: Vec<_> = groups
        .into_par_iter()
        .map(|files| {
            let book = read_book(files, &pattern, &context);
            job.advance();
            book
        })
        .collect();

    let mut library =
        CalibreLibrary::open(root, OpenMode::ReadWrite).map_err(|error| describe(&error))?;
    let mut ids = Vec::with_capacity(books.len());
    let (mut duplicates, mut failures) = (0, 0);
    for book in &books {
        if job.should_stop() {
            break;
        }
        let outcomes = library
            .add_books(std::slice::from_ref(book), Duplicates::Skip)
            .map_err(|error| describe(&error))?;
        for outcome in outcomes {
            match outcome {
                Ok(AddOutcome::Added(id)) => ids.push(id),
                Ok(AddOutcome::Duplicate { .. }) => duplicates += 1,
                Err(error) => {
                    failures += 1;
                    tracing::warn!(title = %book.title, error = %describe(&error), "book not added");
                }
            }
        }
        job.advance();
    }
    library.flush_backups().map_err(|error| describe(&error))?;
    Ok(Done {
        summary: summary(ids.len(), duplicates, failures),
        output: AddedBooks {
            root: root.to_owned(),
            ids,
        },
    })
}

/// "Added 3 books", with the duplicates skipped and failures if there were any.
fn summary(added: usize, duplicates: usize, failures: usize) -> String {
    let books = |count: usize| if count == 1 { "book" } else { "books" };
    let mut text = format!("Added {added} {}", books(added));
    // `write!` appends to the string in place; writing to a `String` cannot fail.
    if duplicates > 0 {
        let _ = write!(text, ", skipped {duplicates} already in the library");
    }
    if failures > 0 {
        let _ = write!(text, ", {failures} could not be added");
    }
    text
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use eframe::egui;

    use super::*;
    use crate::jobs::Jobs;
    use crate::library::tests::library_with;

    #[test]
    fn books_are_added_and_duplicates_skipped() {
        let library = library_with(&["Dune"]);
        let inbox = tempfile::tempdir().expect("temp dir");
        let emma = inbox.path().join("Emma - Jane Austen.txt");
        std::fs::write(&emma, "Emma").expect("write a book");
        let again = inbox.path().join("Emma - Jane Austen.epub");
        std::fs::write(&again, "not really an epub").expect("write a book");
        let other = inbox.path().join("Walden - Henry David Thoreau.txt");
        std::fs::write(&other, "Walden").expect("write a book");
        let root = library.path().to_owned();
        let mut jobs = Jobs::default();

        jobs.spawn("Add".to_owned(), &egui::Context::default(), move |job| {
            add_books(&root, vec![emma, again, other], job)
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut outputs = Vec::new();
        while outputs.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            outputs = jobs.poll();
        }

        let (_, added) = outputs.pop().expect("the job finished");
        assert_eq!(added.ids.len(), 2, "two books from three files");
        let reopened =
            CalibreLibrary::open(library.path(), OpenMode::ReadOnly).expect("open the library");
        let emma = reopened.book(added.ids[0]).expect("load the book");
        assert_eq!(emma.title, "Emma");
        assert_eq!(emma.authors[0].name, "Jane Austen");
        assert_eq!(emma.files.len(), 2);
    }

    #[test]
    fn summaries_count_what_happened() {
        assert_eq!(summary(1, 0, 0), "Added 1 book");
        assert_eq!(
            summary(3, 2, 1),
            "Added 3 books, skipped 2 already in the library, 1 could not be added"
        );
    }
}
