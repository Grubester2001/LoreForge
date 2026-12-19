//! The file operations a library needs, behind a trait so tests can use an in-memory fake.

use std::fmt;
use std::fs::OpenOptions;
use std::io;
use std::path::Path;
use std::time::UNIX_EPOCH;

/// A file's size and modification time, used to tell whether a cached hash is still valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    /// Size in bytes.
    pub size: u64,
    /// Modification time in nanoseconds since 1970 (0 where the platform has none).
    pub modified_ns: i64,
}

/// A BLAKE3 hash of a file's contents.
pub(crate) type ContentHash = [u8; blake3::OUT_LEN];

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

    /// Create or replace the file at `path` with `contents`, so that readers see either the old
    /// or the new contents, never a partly written file. The parent folder must exist.
    fn write_atomically(&self, path: &Path, contents: &[u8]) -> io::Result<()>;

    /// Copy a file. Fails if `to` already exists, rather than replacing it.
    fn copy_new(&self, from: &Path, to: &Path) -> io::Result<()>;

    /// Delete a file.
    fn remove_file(&self, path: &Path) -> io::Result<()>;

    /// The size and modification time of a file; fails if it is missing or not a file.
    fn stamp(&self, path: &Path) -> io::Result<FileStamp>;

    /// Hash a file's contents.
    fn content_hash(&self, path: &Path) -> io::Result<ContentHash>;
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

    fn write_atomically(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        // Write beside the target, then rename over it: a rename within one folder replaces the
        // old file in a single step on Windows, Linux and macOS alike.
        let mut temporary_name = path.file_name().unwrap_or_default().to_os_string();
        temporary_name.push(".loreforge-tmp");
        let temporary = path.with_file_name(temporary_name);
        let written =
            std::fs::write(&temporary, contents).and_then(|()| std::fs::rename(&temporary, path));
        if written.is_err() {
            // Best effort: the original error matters more than a failed clean-up.
            let _ = std::fs::remove_file(&temporary);
        }
        written
    }

    fn copy_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        let mut source = std::fs::File::open(from)?;
        // `create_new` fails if the target exists, checked atomically by the operating system.
        let mut target = OpenOptions::new().write(true).create_new(true).open(to)?;
        let copied = io::copy(&mut source, &mut target).and_then(|_bytes| target.sync_all());
        if copied.is_err() {
            drop(target);
            let _ = std::fs::remove_file(to);
        }
        copied
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    fn stamp(&self, path: &Path) -> io::Result<FileStamp> {
        let metadata = std::fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a file", path.display()),
            ));
        }
        let modified_ns = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .and_then(|since_epoch| i64::try_from(since_epoch.as_nanos()).ok())
            .unwrap_or_default();
        Ok(FileStamp {
            size: metadata.len(),
            modified_ns,
        })
    }

    fn content_hash(&self, path: &Path) -> io::Result<ContentHash> {
        // Memory-maps large files and hashes them on all cores with SIMD; small files are read
        // normally, where mapping would cost more than it saves.
        let mut hasher = blake3::Hasher::new();
        hasher.update_mmap_rayon(path)?;
        Ok(*hasher.finalize().as_bytes())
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
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use super::*;

    /// An in-memory file system: every path (file or folder) mapped to its contents, which are
    /// empty for folders.
    #[derive(Debug, Default)]
    pub struct MemoryFiles {
        entries: Mutex<BTreeMap<PathBuf, Vec<u8>>>,
        /// When set, renaming, copying or writing to this path fails, to exercise error handling.
        pub fail_path: Mutex<Option<PathBuf>>,
        /// How many files have been hashed, to check hashes are cached and only computed when
        /// needed.
        pub hash_calls: std::sync::atomic::AtomicUsize,
    }

    impl MemoryFiles {
        /// Add an empty file and all of its parent folders.
        pub fn add_file(&self, path: &Path) {
            self.add_ancestors(path);
        }

        /// Add a file with `contents`, and all of its parent folders.
        pub fn add_file_with(&self, path: &Path, contents: &[u8]) {
            self.add_ancestors(path);
            self.lock().insert(path.to_path_buf(), contents.to_vec());
        }

        /// Every stored path, for assertions.
        pub fn paths(&self) -> Vec<PathBuf> {
            self.lock().keys().cloned().collect()
        }

        /// The contents of a file, or `None` if it does not exist.
        pub fn bytes(&self, path: &Path) -> Option<Vec<u8>> {
            self.lock().get(path).cloned()
        }

        /// The contents of a file as text, or `None` if it does not exist.
        pub fn text(&self, path: &Path) -> Option<String> {
            self.lock()
                .get(path)
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        }

        fn add_ancestors(&self, path: &Path) {
            let mut entries = self.lock();
            for ancestor in path.ancestors() {
                entries.entry(ancestor.to_path_buf()).or_default();
            }
        }

        fn fails_at(&self, path: &Path) -> io::Result<()> {
            let fail_path = self
                .fail_path
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if fail_path.as_deref() == Some(path) {
                return Err(io::Error::other("injected failure"));
            }
            Ok(())
        }

        fn lock(&self) -> MutexGuard<'_, BTreeMap<PathBuf, Vec<u8>>> {
            self.entries.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl LibraryFiles for MemoryFiles {
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.fails_at(to)?;
            let mut entries = self.lock();
            if !entries.contains_key(from) {
                return Err(io::ErrorKind::NotFound.into());
            }
            if entries.contains_key(to) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let moved: Vec<PathBuf> = entries
                .keys()
                .filter(|path| path.starts_with(from))
                .cloned()
                .collect();
            for path in moved {
                let contents = entries.remove(&path).unwrap_or_default();
                let suffix = path.strip_prefix(from).expect("filtered by prefix");
                entries.insert(to.join(suffix), contents);
            }
            Ok(())
        }

        fn create_dir_all(&self, path: &Path) -> io::Result<()> {
            self.add_ancestors(path);
            Ok(())
        }

        fn exists(&self, path: &Path) -> bool {
            self.lock().contains_key(path)
        }

        fn remove_dir_if_empty(&self, path: &Path) -> io::Result<()> {
            let mut entries = self.lock();
            let has_children = entries.keys().any(|entry| entry.parent() == Some(path));
            if !has_children {
                entries.remove(path);
            }
            Ok(())
        }

        fn write_atomically(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
            self.fails_at(path)?;
            let mut entries = self.lock();
            let parent_exists = path
                .parent()
                .is_none_or(|parent| parent.as_os_str().is_empty() || entries.contains_key(parent));
            if !parent_exists {
                return Err(io::ErrorKind::NotFound.into());
            }
            entries.insert(path.to_path_buf(), contents.to_vec());
            Ok(())
        }

        fn copy_new(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.fails_at(to)?;
            let mut entries = self.lock();
            let contents = entries.get(from).cloned().ok_or(io::ErrorKind::NotFound)?;
            if entries.contains_key(to) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            if !to
                .parent()
                .is_some_and(|parent| entries.contains_key(parent))
            {
                return Err(io::ErrorKind::NotFound.into());
            }
            entries.insert(to.to_path_buf(), contents);
            Ok(())
        }

        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.lock()
                .remove(path)
                .map(drop)
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }

        fn stamp(&self, path: &Path) -> io::Result<FileStamp> {
            let entries = self.lock();
            let contents = entries.get(path).ok_or(io::ErrorKind::NotFound)?;
            Ok(FileStamp {
                size: u64::try_from(contents.len()).unwrap_or(u64::MAX),
                modified_ns: 0,
            })
        }

        fn content_hash(&self, path: &Path) -> io::Result<ContentHash> {
            self.hash_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let entries = self.lock();
            let contents = entries.get(path).ok_or(io::ErrorKind::NotFound)?;
            Ok(*blake3::hash(contents).as_bytes())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_creates_and_replaces_without_leftovers() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let target = folder.path().join("metadata.opf");

        OsFiles.write_atomically(&target, b"first")?;
        OsFiles.write_atomically(&target, b"second")?;

        assert_eq!(std::fs::read(&target)?, b"second");
        assert_eq!(
            std::fs::read_dir(folder.path())?.count(),
            1,
            "no temporary file left"
        );
        Ok(())
    }

    #[test]
    fn copy_new_never_replaces() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let source = folder.path().join("a.epub");
        let target = folder.path().join("b.epub");
        std::fs::write(&source, b"book")?;
        std::fs::write(&target, b"other")?;

        let result = OsFiles.copy_new(&source, &target);

        assert_eq!(
            result.map_err(|error| error.kind()),
            Err(io::ErrorKind::AlreadyExists)
        );
        assert_eq!(std::fs::read(&target)?, b"other");
        Ok(())
    }

    #[test]
    fn stamp_and_hash_describe_contents() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("a.epub");
        std::fs::write(&path, b"book")?;

        let stamp = OsFiles.stamp(&path)?;

        assert_eq!(stamp.size, 4);
        assert_eq!(
            OsFiles.content_hash(&path)?,
            *blake3::hash(b"book").as_bytes()
        );
        assert!(
            OsFiles.stamp(folder.path()).is_err(),
            "folders have no stamp"
        );
        Ok(())
    }

    #[test]
    fn atomic_write_into_missing_folder_fails_cleanly() {
        let folder = tempfile::tempdir().expect("temp dir");
        let target = folder.path().join("missing").join("metadata.opf");

        assert!(OsFiles.write_atomically(&target, b"x").is_err());
    }
}
