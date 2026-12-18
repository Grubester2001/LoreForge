//! Adding the files a watched folder reports (see [`crate::library::watch`]).

use std::path::PathBuf;

use super::add::{AddOutcome, Duplicates};
use super::{CalibreLibrary, LibraryError};
use crate::library::import::{FileNamePattern, NewBook, group_files};

/// One book [`CalibreLibrary::auto_add`] tried to add, with what happened to it.
pub type AutoAdded = (NewBook, Result<AddOutcome, LibraryError>);

/// How [`CalibreLibrary::auto_add`] treats the files it is given.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AutoAddOptions {
    /// Whether books matching one already in the library are skipped or added anyway.
    pub duplicates: Duplicates,
    /// Whether to delete the original files of books that were added, emptying the watched
    /// folder as Calibre's automatic adding does. Skipped duplicates and files that could not
    /// be added always stay where they are.
    pub remove_added: bool,
    /// How to read metadata from file names.
    pub pattern: FileNamePattern,
}

impl CalibreLibrary {
    /// Add the book files a watched folder reported.
    ///
    /// Files with the same name become one book with several formats; files that are not books
    /// are ignored.
    ///
    /// # Arguments
    ///
    /// * `files` - Finished files, e.g. a batch from
    ///   [`FolderWatcher::batches`](crate::library::watch::FolderWatcher::batches).
    /// * `options` - Duplicate handling, whether to remove the originals, and the file name
    ///   pattern.
    ///
    /// # Returns
    ///
    /// Each book with what happened to it. An original that could not be removed is logged
    /// and left in place; adding it again later is caught as a duplicate.
    ///
    /// # Errors
    ///
    /// As [`Self::add_books`].
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use loreforge_core::library::calibre::{AutoAddOptions, CalibreLibrary, OpenMode};
    /// use loreforge_core::library::watch::{DEFAULT_SETTLE, FolderWatcher};
    ///
    /// let mut library = CalibreLibrary::open("C:/Books/Calibre Library", OpenMode::ReadWrite)?;
    /// let watcher = FolderWatcher::start("C:/Books/Inbox".as_ref(), DEFAULT_SETTLE)?;
    /// for batch in watcher.batches() {
    ///     for (book, outcome) in library.auto_add(&batch, &AutoAddOptions::default())? {
    ///         println!("{}: {outcome:?}", book.title);
    ///     }
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn auto_add(
        &mut self,
        files: &[PathBuf],
        options: &AutoAddOptions,
    ) -> Result<Vec<AutoAdded>, LibraryError> {
        // `iter().cloned()` copies the paths, because grouping takes ownership of them.
        let books = group_files(files.iter().cloned(), &options.pattern);
        let outcomes = self.add_books(&books, options.duplicates)?;
        let results: Vec<_> = books.into_iter().zip(outcomes).collect();
        if options.remove_added {
            for (book, outcome) in &results {
                if let Ok(AddOutcome::Added(id)) = outcome {
                    for file in &book.files {
                        if let Err(error) = self.files.remove_file(file) {
                            tracing::warn!(book = %id, %error, "could not remove an added file");
                        }
                    }
                }
            }
        }
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::library::calibre::files::LibraryFiles;
    use crate::library::calibre::test_support::empty_library_with_files;

    fn inbox(names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|name| Path::new("in").join(name))
            .collect()
    }

    #[test]
    fn groups_formats_adds_and_removes_originals() -> Result<(), LibraryError> {
        let (mut library, files) = empty_library_with_files();
        files.add_file_with(Path::new("in/Dune - Frank Herbert.epub"), b"spice");
        files.add_file_with(Path::new("in/Dune - Frank Herbert.pdf"), b"spice pdf");
        files.add_file_with(Path::new("in/notes.tmp"), b"not a book");
        let batch = inbox(&[
            "Dune - Frank Herbert.pdf",
            "notes.tmp",
            "Dune - Frank Herbert.epub",
        ]);

        let results = library.auto_add(
            &batch,
            &AutoAddOptions {
                remove_added: true,
                ..AutoAddOptions::default()
            },
        )?;

        assert_eq!(results.len(), 1);
        let (book, outcome) = &results[0];
        assert_eq!(book.files.len(), 2);
        assert!(matches!(outcome, Ok(AddOutcome::Added(_))));
        assert_eq!(library.books()?[0].files.len(), 2);
        assert!(!files.exists(Path::new("in/Dune - Frank Herbert.epub")));
        assert!(!files.exists(Path::new("in/Dune - Frank Herbert.pdf")));
        assert!(
            files.exists(Path::new("in/notes.tmp")),
            "not a book: untouched"
        );
        Ok(())
    }

    #[test]
    fn duplicates_and_kept_originals_stay() -> Result<(), LibraryError> {
        let (mut library, files) = empty_library_with_files();
        files.add_file_with(Path::new("in/Dune - Frank Herbert.epub"), b"spice");
        files.add_file_with(Path::new("in/again.epub"), b"spice");
        let remove = AutoAddOptions {
            remove_added: true,
            ..AutoAddOptions::default()
        };

        library.auto_add(
            &inbox(&["Dune - Frank Herbert.epub"]),
            &AutoAddOptions::default(),
        )?;
        let second = library.auto_add(&inbox(&["again.epub"]), &remove)?;

        assert!(matches!(second[0].1, Ok(AddOutcome::Duplicate { .. })));
        assert!(
            files.exists(Path::new("in/Dune - Frank Herbert.epub")),
            "kept by default"
        );
        assert!(files.exists(Path::new("in/again.epub")), "duplicate stays");
        Ok(())
    }
}
