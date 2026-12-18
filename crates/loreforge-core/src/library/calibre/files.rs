//! The file operations a library needs, behind a trait so tests can use an in-memory fake.

use std::fmt;
use std::io;
use std::path::Path;

/// File-system operations used to keep book folders in step with their metadata.
///
/// `Send + Sync` lets a library (and the trait object inside it) move between threads.
pub(crate) trait LibraryFiles: fmt::Debug + Send + Sync {
    /// Rename a file or folder. Fails if `to` already exists.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;

    /// Create a folder and any missing parents.
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;

    /// Whether a file or folder exists at `path`.
    fn exists(&self, path: &Path) -> bool;

    /// Remove a folder if it is empty; a non-empty or missing folder is left alone.
    fn remove_dir_if_empty(&self, path: &Path) -> io::Result<()>;
}

/// The real file system.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct OsFiles;

impl LibraryFiles for OsFiles {
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        // `std::fs::rename` silently replaces an existing file on Unix, so check first.
        if to.exists() && !same_entry_ignoring_case(from, to) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} already exists", to.display()),
            ));
        }
        std::fs::rename(from, to)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn remove_dir_if_empty(&self, path: &Path) -> io::Result<()> {
        match std::fs::remove_dir(path) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotFound
                ) =>
            {
                Ok(())
            }
            other => other,
        }
    }
}

/// On case-insensitive file systems (Windows, macOS) `a/Dune` and `A/dune` name the same entry,
/// so renaming one to the other is a case change, not a collision.
pub(super) fn same_entry_ignoring_case(from: &Path, to: &Path) -> bool {
    from.to_string_lossy()
        .eq_ignore_ascii_case(&to.to_string_lossy())
}

#[cfg(test)]
pub(crate) mod memory {
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::sync::{Mutex, PoisonError};

    use super::*;

    /// An in-memory file system holding a set of paths (files and folders alike).
    #[derive(Debug, Default)]
    pub struct MemoryFiles {
        entries: Mutex<BTreeSet<PathBuf>>,
        /// When set, renaming to this path fails, to exercise error handling.
        pub fail_rename_to: Mutex<Option<PathBuf>>,
    }

    impl MemoryFiles {
        /// Add a file and all of its parent folders.
        pub fn add_file(&self, path: &Path) {
            let mut entries = self.lock();
            entries.extend(path.ancestors().map(Path::to_path_buf));
        }

        /// Every stored path, for assertions.
        pub fn paths(&self) -> BTreeSet<PathBuf> {
            self.lock().clone()
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, BTreeSet<PathBuf>> {
            self.entries.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl LibraryFiles for MemoryFiles {
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            let fail_target = self
                .fail_rename_to
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if fail_target.as_deref() == Some(to) {
                return Err(io::Error::other("injected failure"));
            }
            let mut entries = self.lock();
            if !entries.contains(from) {
                return Err(io::ErrorKind::NotFound.into());
            }
            if entries.contains(to) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let moved: Vec<PathBuf> = entries
                .iter()
                .filter(|path| path.starts_with(from))
                .cloned()
                .collect();
            for path in moved {
                entries.remove(&path);
                let suffix = path.strip_prefix(from).expect("filtered by prefix");
                entries.insert(to.join(suffix));
            }
            Ok(())
        }

        fn create_dir_all(&self, path: &Path) -> io::Result<()> {
            self.lock().extend(path.ancestors().map(Path::to_path_buf));
            Ok(())
        }

        fn exists(&self, path: &Path) -> bool {
            self.lock().contains(path)
        }

        fn remove_dir_if_empty(&self, path: &Path) -> io::Result<()> {
            let mut entries = self.lock();
            let has_children = entries.iter().any(|entry| entry.parent() == Some(path));
            if !has_children {
                entries.remove(path);
            }
            Ok(())
        }
    }
}
