//! Keeping a book's folder and file names in step with its title and first author.
//!
//! When the title or first author changes, Calibre renames the book's folder and files (see
//! [`layout`](super::layout)). The renames happen inside the database transaction, before it
//! commits; every rename is logged so that if anything later fails, the renames are reversed and
//! the files end up where the unchanged database says they are.

use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, Transaction, params};

use super::files::{LibraryFiles, same_entry_ignoring_case};
use super::layout::{book_folder, file_stem};
use super::{LibraryError, author_name_from_db};
use crate::library::ids::BookId;

/// Renames already carried out for one change, so they can be undone or finished.
#[derive(Debug, Default)]
#[must_use = "a move log must be finished after commit or undone after failure"]
pub(super) struct MoveLog {
    renames: Vec<(PathBuf, PathBuf)>,
    /// Folder that may be left empty once the change is committed (the old author folder).
    old_parent: Option<PathBuf>,
    /// Folder created for the new location, removed again on undo if it ends up empty.
    new_parent: Option<PathBuf>,
}

impl MoveLog {
    /// Rename `from` to `to` and remember it.
    fn rename(&mut self, files: &dyn LibraryFiles, from: &Path, to: &Path) -> std::io::Result<()> {
        files.rename(from, to)?;
        self.renames.push((from.to_path_buf(), to.to_path_buf()));
        Ok(())
    }

    /// Reverse every rename, newest first. Failures are logged: there is nothing more to do.
    pub(super) fn undo(self, files: &dyn LibraryFiles) {
        for (from, to) in self.renames.into_iter().rev() {
            if let Err(error) = files.rename(&to, &from) {
                tracing::error!(
                    from = %to.display(),
                    to = %from.display(),
                    %error,
                    "could not undo a rename; the book's files may need moving by hand"
                );
            }
        }
        if let Some(parent) = self.new_parent {
            remove_if_empty(files, &parent);
        }
    }

    /// Clean up after a committed change: remove the old author folder if it is now empty.
    pub(super) fn finish(self, files: &dyn LibraryFiles) {
        if let Some(parent) = self.old_parent {
            remove_if_empty(files, &parent);
        }
    }
}

/// Remove an empty folder, logging rather than failing: a leftover empty folder is harmless.
fn remove_if_empty(files: &dyn LibraryFiles, folder: &Path) {
    if let Err(error) = files.remove_dir_if_empty(folder) {
        tracing::warn!(folder = %folder.display(), %error, "could not remove empty folder");
    }
}

/// Move a book's folder and files to the names its current title and first author call for, and
/// record the new names in the database.
///
/// # Errors
///
/// Returns [`LibraryError::PathConflict`] if another folder already has the new name,
/// [`LibraryError::Io`] if a rename fails, or [`LibraryError::Database`]. Renames already done
/// are reversed before returning an error.
pub(super) fn relocate_book(
    transaction: &Transaction<'_>,
    files: &dyn LibraryFiles,
    root: &Path,
    book: BookId,
) -> Result<MoveLog, LibraryError> {
    let (title, old_path): (String, String) = transaction
        .prepare_cached("SELECT title, path FROM books WHERE id = ?1")?
        .query_row([book], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let first_author = transaction
        .prepare_cached(
            "SELECT authors.name FROM books_authors_link AS link \
             JOIN authors ON authors.id = link.author WHERE link.book = ?1 \
             ORDER BY link.id LIMIT 1",
        )?
        .query_row([book], |row| row.get(0))
        .optional()?
        .map_or_else(String::new, author_name_from_db);
    let new_path = book_folder(book, &title, &first_author);
    let new_stem = file_stem(&title, &first_author);
    let stored_files: Vec<(String, String)> = transaction
        .prepare_cached("SELECT format, name FROM data WHERE book = ?1")?
        .query_map([book], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;

    let mut log = MoveLog::default();
    let outcome = move_files(
        files,
        &mut log,
        &root.join(&old_path),
        &root.join(&new_path),
        &stored_files,
        &new_stem,
    )
    .and_then(|()| {
        transaction
            .prepare_cached("UPDATE books SET path = ?1 WHERE id = ?2")?
            .execute(params![new_path, book])?;
        transaction
            .prepare_cached("UPDATE data SET name = ?1 WHERE book = ?2")?
            .execute(params![new_stem, book])?;
        Ok(())
    });
    match outcome {
        Ok(()) => Ok(log),
        Err(error) => {
            log.undo(files);
            Err(error)
        }
    }
}

/// Rename the book folder from `old_dir` to `new_dir`, then each stored file to `new_stem`.
fn move_files(
    files: &dyn LibraryFiles,
    log: &mut MoveLog,
    old_dir: &Path,
    new_dir: &Path,
    stored_files: &[(String, String)],
    new_stem: &str,
) -> Result<(), LibraryError> {
    if old_dir != new_dir {
        if !files.exists(old_dir) {
            tracing::warn!(folder = %old_dir.display(), "book folder is missing; updating its path only");
            return Ok(());
        }
        if files.exists(new_dir) && !same_entry_ignoring_case(old_dir, new_dir) {
            return Err(LibraryError::PathConflict {
                path: new_dir.to_path_buf(),
            });
        }
        if let Some(parent) = new_dir.parent()
            && !files.exists(parent)
        {
            files.create_dir_all(parent)?;
            log.new_parent = Some(parent.to_path_buf());
        }
        log.rename(files, old_dir, new_dir)?;
        log.old_parent = old_dir
            .parent()
            .filter(|old_parent| Some(*old_parent) != new_dir.parent())
            .map(Path::to_path_buf);
    }

    for (format, old_stem) in stored_files {
        if old_stem == new_stem {
            continue;
        }
        let extension = format.to_ascii_lowercase();
        let from = new_dir.join(format!("{old_stem}.{extension}"));
        if files.exists(&from) {
            log.rename(
                files,
                &from,
                &new_dir.join(format!("{new_stem}.{extension}")),
            )?;
        } else {
            tracing::warn!(file = %from.display(), "book file is missing; updating its name only");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, PoisonError};

    use super::*;
    use crate::library::calibre::CalibreLibrary;
    use crate::library::calibre::test_support::{MemoryFiles, empty_library_with_files};

    const BOOK: BookId = BookId::new(1);

    /// A library holding Dune by Frank Herbert, laid out on disk as Calibre would.
    fn library_with_dune() -> (CalibreLibrary, Arc<MemoryFiles>) {
        let (library, files) = empty_library_with_files();
        library
            .conn
            .execute_batch(
                "INSERT INTO books(id, title, path) VALUES (1, 'Dune', 'Frank Herbert/Dune (1)');
                 INSERT INTO authors(id, name, sort) VALUES (1, 'Frank Herbert', 'Herbert, Frank');
                 INSERT INTO books_authors_link(book, author) VALUES (1, 1);
                 INSERT INTO data(book, format, uncompressed_size, name)
                     VALUES (1, 'EPUB', 1, 'Dune - Frank Herbert'),
                            (1, 'TXT', 1, 'Dune - Frank Herbert');",
            )
            .expect("seed book");
        for file in [
            "Dune - Frank Herbert.epub",
            "Dune - Frank Herbert.txt",
            "cover.jpg",
            "metadata.opf",
        ] {
            files.add_file(&Path::new("library/Frank Herbert/Dune (1)").join(file));
        }
        (library, files)
    }

    fn stored_paths(library: &CalibreLibrary) -> (String, Vec<String>) {
        let path = library
            .conn
            .query_row("SELECT path FROM books WHERE id = 1", [], |row| row.get(0))
            .expect("book path");
        let names = library
            .conn
            .prepare("SELECT name FROM data WHERE book = 1")
            .expect("prepare")
            .query_map([], |row| row.get(0))
            .expect("query")
            .collect::<rusqlite::Result<_>>()
            .expect("names");
        (path, names)
    }

    #[test]
    fn title_change_renames_folder_and_files() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();

        library.set_title(BOOK, "Dune Messiah")?;

        let folder = Path::new("library/Frank Herbert/Dune Messiah (1)");
        let paths = files.paths();
        assert!(paths.contains(&folder.join("Dune Messiah - Frank Herbert.epub")));
        assert!(paths.contains(&folder.join("Dune Messiah - Frank Herbert.txt")));
        assert!(paths.contains(&folder.join("cover.jpg")));
        assert!(!files.exists(Path::new("library/Frank Herbert/Dune (1)")));
        let (path, names) = stored_paths(&library);
        assert_eq!(path, "Frank Herbert/Dune Messiah (1)");
        assert!(
            names
                .iter()
                .all(|name| name == "Dune Messiah - Frank Herbert")
        );
        Ok(())
    }

    #[test]
    fn author_change_moves_folder_and_removes_empty_author_folder() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();

        library.set_authors(BOOK, &["Brian Herbert", "Kevin J. Anderson"])?;

        let folder = Path::new("library/Brian Herbert/Dune (1)");
        assert!(files.exists(&folder.join("Dune - Brian Herbert.epub")));
        assert!(!files.exists(Path::new("library/Frank Herbert")));
        assert_eq!(stored_paths(&library).0, "Brian Herbert/Dune (1)");
        Ok(())
    }

    #[test]
    fn unchanged_names_touch_nothing() -> Result<(), LibraryError> {
        let (mut library, files) = library_with_dune();
        let before = files.paths();

        library.set_title(BOOK, "Dune")?;

        assert_eq!(files.paths(), before);
        Ok(())
    }

    #[test]
    fn existing_target_folder_is_a_conflict_and_changes_nothing() {
        let (mut library, files) = library_with_dune();
        files.add_file(Path::new(
            "library/Frank Herbert/Dune Messiah (1)/other.txt",
        ));
        let before = files.paths();

        let result = library.set_title(BOOK, "Dune Messiah");

        assert!(matches!(result, Err(LibraryError::PathConflict { .. })));
        assert_eq!(files.paths(), before);
        let title: String = library
            .conn
            .query_row("SELECT title FROM books", [], |row| row.get(0))
            .expect("title");
        assert_eq!(title, "Dune");
    }

    #[test]
    fn failed_file_rename_undoes_folder_move_and_rolls_back() {
        let (mut library, files) = library_with_dune();
        let before = files.paths();
        *files
            .fail_rename_to
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(PathBuf::from(
            "library/Frank Herbert/Dune Messiah (1)/Dune Messiah - Frank Herbert.txt",
        ));

        let result = library.set_title(BOOK, "Dune Messiah");

        assert!(matches!(result, Err(LibraryError::Io(_))));
        assert_eq!(files.paths(), before);
        assert_eq!(
            stored_paths(&library),
            (
                "Frank Herbert/Dune (1)".to_owned(),
                vec!["Dune - Frank Herbert".to_owned(); 2]
            )
        );
    }

    #[test]
    fn missing_folder_only_updates_the_database() -> Result<(), LibraryError> {
        let (mut library, _files) = empty_library_with_files();
        library.conn.execute(
            "INSERT INTO books(id, title, path) VALUES (1, 'Dune', 'Gone/Dune (1)')",
            [],
        )?;

        library.set_title(BOOK, "Dune Messiah")?;

        assert_eq!(stored_paths(&library).0, "Unknown/Dune Messiah (1)");
        Ok(())
    }
}
